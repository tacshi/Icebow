// Regression tests for plugins/slack/server.mjs:
// B5 (dead Socket Mode liveness watchdog), B6 (transient auth/secret retry),
// B9 (5xx retry on chunked replies), B14 (inbound unescape + outbound escape),
// B15 (file_share + thread_broadcast), B16 (list_channels pagination),
// and dedup order when auth.test failed before message + app_mention.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createMockServer, createPluginHost, waitFor } from './host.mjs';

const slackHost = createPluginHost('slack');

const BASE_CONFIG = {
  listen_enabled: true,
  allowed_user_ids: 'U111',
  allowed_channels: '',
};

test('B5: Slack Socket Mode watchdog drops and reconnects when a dead server stops sending pings or frames', async () => {
  let wsCount = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/auth.test') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, user_id: 'UBOT' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.ignoreCloseHandshake = wsCount === 1;
      conn.sendJson({ type: 'hello' });
      if (wsCount === 1) {
        // Send one ping while healthy, then go completely silent like a half-open dead socket.
        setTimeout(() => conn.ping('alive'), 60);
      }
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_IDLE_TIMEOUT_MS: '180',
        SLACK_BACKOFF_MS: '40',
      },
      secrets: { SLACK_APP_TOKEN: 'xapp-test' },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    await waitFor('Slack reconnects after dead socket silence', () => wsCount >= 2, { timeoutMs: 3000 });
    assert.ok(wsCount >= 2);
  } finally {
    await mock.close();
  }
});

test('B5: Slack Socket Mode stays connected while server keeps sending WebSocket pings', async () => {
  let wsCount = 0;
  let pingInterval = null;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/auth.test') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, user_id: 'UBOT' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ type: 'hello' });
      pingInterval = setInterval(() => conn.ping('keepalive'), 80);
      conn.on('close', () => clearInterval(pingInterval));
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_IDLE_TIMEOUT_MS: '350',
        SLACK_BACKOFF_MS: '40',
      },
      secrets: { SLACK_APP_TOKEN: 'xapp-test' },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('initial WS connected', () => wsCount === 1);
    await new Promise((r) => setTimeout(r, 600));
    assert.equal(wsCount, 1, 'healthy pinged Slack socket must not spuriously reconnect');
  } finally {
    if (pingInterval) clearInterval(pingInterval);
    await mock.close();
  }
});

test('B6: Slack retries Socket Mode after transient auth.get_token or secrets.get failure', async () => {
  let wsCount = 0;
  let authCalls = 0;
  let secretCalls = 0;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/auth.test') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, user_id: 'UBOT' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ type: 'hello' });
      if (wsCount === 1) {
        setTimeout(() => conn.close(1000), 30);
      }
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_BACKOFF_MS: '40',
      },
      answer: (method, params) => {
        if (method === 'auth.get_token') {
          authCalls += 1;
          if (authCalls === 2) throw new Error('transient connector refresh failure');
          return { access_token: 'xoxb-tok', credential: 'oauth' };
        }
        if (method === 'secrets.get' && params?.key === 'SLACK_APP_TOKEN') {
          secretCalls += 1;
          if (secretCalls === 2) throw new Error('transient vault read failure');
          return { value: 'xapp-test' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });

    await waitFor('Slack reconnects after transient auth + secret failures', () => wsCount >= 2, {
      timeoutMs: 3000,
    });
    assert.ok(authCalls >= 3);
    assert.ok(secretCalls >= 3);
  } finally {
    await mock.close();
  }
});

test('B9: Slack retries transient 503 when posting chunked chat replies', async () => {
  const posted = [];
  let attempts = 0;
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/chat.postMessage' && req.method === 'POST') {
        attempts += 1;
        if (attempts === 2) {
          res.writeHead(503, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ ok: false, error: 'service_unavailable' }));
          return;
        }
        posted.push(bodyJson.text);
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, ts: `100.${attempts}` }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_PACE_MS: '0',
        SLACK_RETRY_MS: '20',
      },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        return undefined;
      },
    });
    await plugin.ask('initialize', {
      config: { ...BASE_CONFIG, allowed_user_ids: '' },
      owns_host: true,
    });

    const longReply = `${'A'.repeat(3500)}\n\n${'B'.repeat(3500)}\n\n${'C'.repeat(400)}`;
    await plugin.ask('hook', {
      seq: 1,
      event: 'session.turn.after',
      session: 'w-1',
      payload: {
        origin_plugin: 'slack',
        origin_meta: { channel: 'C1', threadTs: '1.0' },
        turn: 1,
        finished: true,
        reply: longReply,
      },
    });

    await waitFor('all 3 Slack reply chunks posted', () => posted.length === 3, { timeoutMs: 3000 });
    assert.equal(posted.length, 3);
    assert.ok(posted[0].includes('AAAA'));
    assert.ok(posted[1].includes('BBBB'));
    assert.ok(posted[2].includes('CCCC'));
  } finally {
    await mock.close();
  }
});

test('B14 & B15: Slack unescapes inbound entities, escapes outbound mentions/entities, and accepts file_share DMs', async () => {
  const createdPrompts = [];
  const postedTexts = [];
  let wsConn = null;

  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/auth.test') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, user_id: 'UBOT' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      if (req.url === '/chat.postMessage') {
        postedTexts.push(bodyJson.text);
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, ts: '200.1' }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsConn = conn;
      conn.sendJson({ type: 'hello' });
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_DEBOUNCE_MS: '10',
        SLACK_PACE_MS: '0',
      },
      secrets: { SLACK_APP_TOKEN: 'xapp-test' },
      answer: (method, params) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        if (method === 'sessions.create') {
          createdPrompts.push(params.prompt);
          return { session: `w-${createdPrompts.length}` };
        }
        if (method === 'sessions.send') {
          createdPrompts.push(params.prompt);
          return { ok: true };
        }
        if (method === 'sessions.get') {
          return { session: { id: params.session, archived: false, settled: false, projects: [] } };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('Slack WS connected', () => wsConn !== null);

    // B14 inbound: HTML entities in Slack event must be unescaped before waking agent.
    wsConn.sendJson({
      envelope_id: 'env-1',
      type: 'events_api',
      payload: {
        event: {
          type: 'message',
          channel_type: 'im',
          channel: 'D1',
          user: 'U111',
          ts: '10.1',
          text: 'is a &lt; b &amp;&amp; c &gt; d?',
        },
      },
    });
    await waitFor('inbound DM wakes session', () => createdPrompts.length >= 1);
    assert.equal(createdPrompts[0], 'is a < b && c > d?');

    // B15: file_share DM with attached file wakes session and includes attachment info.
    wsConn.sendJson({
      envelope_id: 'env-2',
      type: 'events_api',
      payload: {
        event: {
          type: 'message',
          subtype: 'file_share',
          channel_type: 'im',
          channel: 'D1',
          user: 'U111',
          ts: '10.2',
          text: '',
          files: [{ name: 'crash.log', permalink: 'https://files.slack.test/crash.log' }],
        },
      },
    });
    await waitFor('file_share DM wakes session', () => createdPrompts.length >= 2);
    assert.match(createdPrompts[1], /crash\.log/);
    assert.match(createdPrompts[1], /https:\/\/files\.slack\.test\/crash\.log/);

    // B14 outbound: neutralize <!subteam^...>, <@U...>, <!channel>, escape < & >, preserve valid https link.
    await plugin.ask('tool_call', {
      tool: 'post_message',
      arguments: {
        channel: 'C1',
        text: 'ping <!subteam^S0123> <@U777> <!channel> a < b & c > d <https://example.com/q?x=1&y=2|Docs & Guide>',
      },
    });
    assert.equal(postedTexts.length, 1);
    assert.equal(
      postedTexts[0],
      'ping &lt;!subteam^S0123&gt; &lt;@U777&gt; &lt;!channel&gt; a &lt; b &amp; c &gt; d <https://example.com/q?x=1&amp;y=2|Docs &amp; Guide>',
    );
  } finally {
    await mock.close();
  }
});

test('B16: Slack list_channels paginates response_metadata.next_cursor to find channels on later pages', async () => {
  const seenCursors = [];
  const mock = await createMockServer({
    onHttp: (req, res) => {
      const url = new URL(req.url, mock.httpUrl);
      if (url.pathname === '/conversations.list') {
        const cursor = url.searchParams.get('cursor') || '';
        seenCursors.push(cursor);
        if (!cursor) {
          res.writeHead(200, { 'content-type': 'application/json' });
          res.end(
            JSON.stringify({
              ok: true,
              channels: Array.from({ length: 100 }, (_, i) => ({ id: `C${i}`, name: `chan-${i}` })),
              response_metadata: { next_cursor: 'page-2' },
            }),
          );
          return;
        }
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(
          JSON.stringify({
            ok: true,
            channels: [{ id: 'C999', name: 'target-release-ops', topic: { value: 'Releases' } }],
            response_metadata: { next_cursor: '' },
          }),
        );
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
  });

  try {
    const plugin = slackHost({
      env: { SLACK_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { ...BASE_CONFIG, listen_enabled: false }, owns_host: true });

    const result = await plugin.ask('tool_call', {
      tool: 'list_channels',
      arguments: { query: 'target-release-ops' },
    });
    assert.match(result.text, /#target-release-ops \(C999\)/);
    assert.deepEqual(seenCursors, ['', 'page-2']);
  } finally {
    await mock.close();
  }
});

test('Slack dedup order: ignored message when auth.test failed does not cause app_mention to be dropped', async () => {
  const createdPrompts = [];
  let wsConn = null;

  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.url === '/auth.test') {
        // Simulate auth.test failing so sock.botUserId is empty.
        res.writeHead(500, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: false, error: 'internal_error' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsConn = conn;
      conn.sendJson({ type: 'hello' });
    },
  });

  try {
    const plugin = slackHost({
      env: {
        SLACK_API_URL: mock.httpUrl,
        SLACK_DEBOUNCE_MS: '10',
      },
      secrets: { SLACK_APP_TOKEN: 'xapp-test' },
      answer: (method, params) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        if (method === 'sessions.create') {
          createdPrompts.push(params.prompt);
          return { session: 'w-mention' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('Slack WS connected', () => wsConn !== null);

    // Send `message` first (ignored because botUserId is unknown and not DM/bound), then `app_mention` with same ts.
    wsConn.sendJson({
      envelope_id: 'e-msg',
      type: 'events_api',
      payload: {
        event: {
          type: 'message',
          channel: 'C50',
          user: 'U111',
          ts: '50.1',
          text: '<@UBOT> hello there',
        },
      },
    });
    await new Promise((r) => setTimeout(r, 40));
    wsConn.sendJson({
      envelope_id: 'e-mention',
      type: 'events_api',
      payload: {
        event: {
          type: 'app_mention',
          channel: 'C50',
          user: 'U111',
          ts: '50.1',
          text: '<@UBOT> hello there',
        },
      },
    });

    await waitFor('app_mention wakes session', () => createdPrompts.length >= 1, { timeoutMs: 2500 });
    assert.match(createdPrompts[0], /hello there/);
  } finally {
    await mock.close();
  }
});

test('Review #7: superseded Slack connectSocketMode finally block does not clear newer epoch connecting flag', async () => {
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
      if (req.url === '/auth.test') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, user_id: 'UBOT' }));
        return;
      }
      if (req.url === '/apps.connections.open') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, url: mock.wsUrl }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
    onWs: (conn) => {
      wsCount += 1;
      conn.sendJson({ type: 'hello' });
    },
  });

  try {
    const plugin = slackHost({
      env: { SLACK_API_URL: mock.httpUrl },
      secrets: { SLACK_APP_TOKEN: 'xapp-test' },
      answer: async (method) => {
        if (method === 'auth.get_token') {
          authCall += 1;
          if (authCall === 1) await firstAuthGate;
          else if (authCall === 2) await secondAuthGate;
          return { access_token: 'xoxb-tok', credential: 'oauth' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: BASE_CONFIG, owns_host: true });
    await waitFor('first auth call in flight', () => authCall === 1);

    await plugin.ask('connector_changed', {});
    await waitFor('second auth call in flight', () => authCall === 2);

    releaseFirstAuth();
    await new Promise((r) => setTimeout(r, 30));

    await plugin.ask('config_changed', { config: BASE_CONFIG });
    await new Promise((r) => setTimeout(r, 40));

    releaseSecondAuth();
    await waitFor('Slack WS connected once', () => wsCount >= 1);
    await new Promise((r) => setTimeout(r, 80));
    assert.equal(wsCount, 1, 'must open only 1 Socket Mode connection without duplicate concurrent connects');
  } finally {
    await mock.close();
  }
});

test('Review #15 & #17: Slack chunking never splits links/entities across boundaries and avoids blind POST retry on mid-body drop', async () => {
  const posted = [];
  let dropOnce = false;
  let postCalls = 0;
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      if (req.url === '/chat.postMessage' && req.method === 'POST') {
        postCalls += 1;
        if (dropOnce) {
          dropOnce = false;
          // Simulate server already accepting message, then dropping TCP connection mid-response.
          res.writeHead(200, { 'content-type': 'application/json', 'content-length': '50' });
          res.write('{"ok":tr');
          res.destroy();
          return;
        }
        posted.push(bodyJson.text);
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, ts: `300.${postCalls}` }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ ok: true }));
    },
  });

  try {
    const plugin = slackHost({
      env: { SLACK_API_URL: mock.httpUrl, SLACK_PACE_MS: '0', SLACK_RETRY_MS: '10' },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'xoxb-tok', credential: 'oauth' };
        return undefined;
      },
    });
    await plugin.ask('initialize', {
      config: { ...BASE_CONFIG, allowed_user_ids: '' },
      owns_host: true,
    });

    // Review #15: place a Slack link and `&` entities right across the 3800-char chunk boundary with no spaces.
    const link = '<https://example.com/docs/very-long-path?a=1&b=2|Important Docs & Guide>';
    const boundaryText = `${'x'.repeat(3790)}${link}${'&'.repeat(10)}${'y'.repeat(100)}`;
    await plugin.ask('hook', {
      seq: 20,
      event: 'session.turn.after',
      session: 'w-chunk',
      payload: {
        origin_plugin: 'slack',
        origin_meta: { channel: 'C1', threadTs: '1.0' },
        turn: 1,
        finished: true,
        reply: boundaryText,
      },
    });
    await waitFor('chunked Slack reply posted', () => posted.length >= 2);
    const expectedLink = '<https://example.com/docs/very-long-path?a=1&amp;b=2|Important Docs &amp; Guide>';
    assert.ok(
      posted.some((chunk) => chunk.includes(expectedLink)),
      `Slack link must remain intact in one chunk, got endings: ${JSON.stringify(posted.map((c) => [c.slice(0, 40), c.slice(-40)]))}`,
    );
    for (const chunk of posted) {
      assert.doesNotMatch(chunk, /&(?:a|am|amp|l|lt|g|gt)?$/, 'must not end with truncated HTML entity');
    }

    // Review #17: non-idempotent Slack POST /chat.postMessage must NOT blindly retry after a mid-body TCP drop.
    postCalls = 0;
    dropOnce = true;
    await assert.rejects(
      plugin.ask('tool_call', { tool: 'post_message', arguments: { channel: 'C1', text: 'do not duplicate' } }),
    );
    assert.equal(postCalls, 1, 'must not duplicate non-idempotent Slack POST after mid-body TCP reset');
  } finally {
    await mock.close();
  }
});
