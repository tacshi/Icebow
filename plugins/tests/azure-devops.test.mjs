// Regression tests for plugins/azure-devops/server.mjs:
// B11 (deleteBranch checks value[0].success), B13 (latest check status by id/date),
// B16 (PR title filter paging with $skip), request timeout, and transient auth error handling.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createMockServer, createPluginHost } from './host.mjs';

const adoHost = createPluginHost('azure-devops');

test('B11: deleteBranch throws descriptive error when Azure returns HTTP 200 with success: false', async () => {
  let deleteResult = { success: false, updateStatus: 'rejectedByPolicy', customMessage: 'Protected by branch policy' };
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.method === 'GET' && req.url.includes('/refs?')) {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ value: [{ name: 'refs/heads/feat/locked', objectId: 'abc123' }] }));
        return;
      }
      if (req.method === 'POST' && req.url.includes('/refs?')) {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ value: [deleteResult] }));
        return;
      }
      res.writeHead(404).end();
    },
  });

  try {
    const plugin = adoHost({
      env: { AZURE_DEVOPS_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'pat-1', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { organizations: 'acme' } });

    await assert.rejects(
      plugin.ask('forge', { op: 'branches.delete', repo: 'acme/proj/repo', params: { branch: 'feat/locked' } }),
      /Protected by branch policy|rejectedByPolicy/,
    );

    deleteResult = { success: true, updateStatus: 'succeeded' };
    const ok = await plugin.ask('forge', {
      op: 'branches.delete',
      repo: 'acme/proj/repo',
      params: { branch: 'feat/locked' },
    });
    assert.deepEqual(ok, {});
  } finally {
    await mock.close();
  }
});

test('B13: pulls.get keeps the latest check status by id/creationDate regardless of order', async () => {
  let statusesPayload = [
    { id: 1, creationDate: '2026-01-01T00:00:00Z', state: 'failed', context: { genre: 'ci', name: 'build' } },
    { id: 2, creationDate: '2026-01-01T00:05:00Z', state: 'succeeded', context: { genre: 'ci', name: 'build' } },
  ];
  const mock = await createMockServer({
    onHttp: (req, res) => {
      res.writeHead(200, { 'content-type': 'application/json' });
      if (req.url.includes('/pullrequests/17/statuses')) {
        res.end(JSON.stringify({ value: statusesPayload }));
        return;
      }
      if (req.url.includes('/pullrequests/17/threads')) {
        res.end(JSON.stringify({ value: [] }));
        return;
      }
      if (req.url.includes('/connectionData')) {
        res.end(JSON.stringify({ authenticatedUser: { id: 'u1', providerDisplayName: 'Ada' } }));
        return;
      }
      res.end(
        JSON.stringify({
          pullRequestId: 17,
          title: 'PR 17',
          status: 'active',
          sourceRefName: 'refs/heads/feat',
          targetRefName: 'refs/heads/main',
        }),
      );
    },
  });

  try {
    const plugin = adoHost({
      env: { AZURE_DEVOPS_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'pat-1', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { organizations: 'acme' } });

    const asc = await plugin.ask('forge', { op: 'pulls.get', repo: 'acme/proj/repo', params: { number: 17 } });
    assert.equal(asc.checks.length, 1);
    assert.equal(asc.checks[0].name, 'ci/build');
    assert.equal(asc.checks[0].conclusion, 'success');

    // Reversed order must still pick id: 2 succeeded.
    statusesPayload = [...statusesPayload].reverse();
    const desc = await plugin.ask('forge', { op: 'pulls.get', repo: 'acme/proj/repo', params: { number: 17 } });
    assert.equal(desc.checks[0].conclusion, 'success');
  } finally {
    await mock.close();
  }
});

test('B16: pulls.list paginates with $skip when filtering by title query so PR #36 is found', async () => {
  const allPrs = Array.from({ length: 120 }, (_, i) => ({
    pullRequestId: i + 1,
    title: i + 1 === 115 ? 'Target Needle Fix' : `Routine change #${i + 1}`,
    status: 'active',
    sourceRefName: `refs/heads/b-${i + 1}`,
    targetRefName: 'refs/heads/main',
  }));
  const mock = await createMockServer({
    onHttp: (req, res) => {
      const url = new URL(req.url, mock.httpUrl);
      const top = Number(url.searchParams.get('$top') || 30);
      const skip = Number(url.searchParams.get('$skip') || 0);
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ value: allPrs.slice(skip, skip + top) }));
    },
  });

  try {
    const plugin = adoHost({
      env: { AZURE_DEVOPS_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'pat-1', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { organizations: 'acme' } });

    const out = await plugin.ask('forge', {
      op: 'pulls.list',
      repo: 'acme/proj/repo',
      params: { limit: 30, query: 'Needle' },
    });
    assert.equal(out.pulls.length, 1);
    assert.equal(out.pulls[0].number, 115);
  } finally {
    await mock.close();
  }
});

test('adoFetch times out on stalled server and distinguishes transient auth errors from not connected', async () => {
  const hungSockets = [];
  const mock = await createMockServer({
    onHttp: (_req, res) => {
      hungSockets.push(res);
      // Intentionally never respond.
    },
  });

  try {
    let authError = null;
    const plugin = adoHost({
      env: {
        AZURE_DEVOPS_API_URL: mock.httpUrl,
        AZURE_DEVOPS_TIMEOUT_MS: '80',
      },
      answer: (method) => {
        if (method === 'auth.get_token') {
          if (authError) throw new Error(authError);
          return { access_token: 'pat-1', credential: 'api_key' };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: { organizations: 'acme' } });

    // Timeout test: must abort quickly via adoFetch's AbortSignal.timeout, not hang until host RPC timeout.
    const started = Date.now();
    await assert.rejects(
      plugin.ask('forge', { op: 'pulls.list', repo: 'acme/proj/repo', params: {} }, 2000),
      /aborted due to timeout|timeout|abort/i,
    );
    assert.ok(Date.now() - started < 1000, 'adoFetch must abort on its own request timeout');

    // Transient auth error must NOT be mislabeled as "not connected".
    authError = 'Vault temporarily locked';
    await assert.rejects(
      plugin.ask('forge', { op: 'pulls.list', repo: 'acme/proj/repo', params: {} }),
      /Vault temporarily locked/,
    );
  } finally {
    for (const res of hungSockets) res.destroy();
    await mock.close();
  }
});
