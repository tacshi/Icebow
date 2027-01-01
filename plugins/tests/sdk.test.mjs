// Regression tests for plugins/sdk.mjs: B2 (U+2028/U+2029 framing), B7 (target map cap),
// B8 (failed load must retry and never overwrite storage), and surrogate-safe / indent-preserving chunkMessage.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { chunkMessage, fetchJsonWithRetry } from '../sdk.mjs';
import { createPluginHost } from './host.mjs';

const echoHost = createPluginHost(
  `import { hostCall, serve } from './sdk.mjs';
serve({
  echo: (params) => ({ text: params.t }),
  roundtrip: async () => {
    const res = await hostCall('test.echo', {});
    return { value: res.text };
  },
});
`,
  { isScript: true },
);

const storeHost = createPluginHost(
  `import { createBridgeStore, serve } from './sdk.mjs';
const store = createBridgeStore({ targetMapKey: 'byThread', maxBindings: 50, label: 'test' });
serve({
  load: async () => {
    await store.ensureLoaded();
    return {
      mainSessionId: store.bindings.mainSessionId,
      threads: Object.keys(store.bindings.byThread),
      sessions: Object.keys(store.bindings.bySession),
    };
  },
  bindMany: async ({ count, sessionId }) => {
    await store.ensureLoaded();
    store.bindings.mainSessionId = sessionId;
    for (let i = 0; i < count; i += 1) {
      store.bind(\`C1:\${i}.000\`, sessionId, { channel: 'C1', threadTs: \`\${i}.000\`, pad: 'x'.repeat(120) }, { isMain: true });
    }
    await store.save();
    return {
      threads: Object.keys(store.bindings.byThread).length,
      sessions: Object.keys(store.bindings.bySession).length,
    };
  },
  bindOneAndSave: async ({ key, sessionId }) => {
    await store.ensureLoaded();
    store.bindings.mainSessionId = sessionId;
    store.bind(key, sessionId, { channel: 'C1', threadTs: key }, { isMain: true });
    await store.save();
    return { mainSessionId: store.bindings.mainSessionId };
  },
  bindSessionsAndSave: async ({ count, padLen }) => {
    await store.ensureLoaded();
    store.bindings.mainSessionId = 'w-main';
    store.bind('C1:main', 'w-main', { channel: 'C1', threadTs: 'main' }, { isMain: true });
    for (let i = 0; i < count; i += 1) {
      store.bind(
        \`C1:s\${i}\`,
        \`w-s\${i}\`,
        { channel: 'C1', threadTs: \`s\${i}\` },
        { note: 'y'.repeat(padLen) },
        { bindTarget: false },
      );
    }
    await store.save();
    return {
      sessions: Object.keys(store.bindings.bySession),
      threads: Object.keys(store.bindings.byThread),
    };
  },
  bindEqualTimestampAndTrim: async () => {
    await store.ensureLoaded();
    const realNow = Date.now;
    Date.now = () => 1700000000000;
    try {
      for (let i = 0; i < 55; i += 1) {
        store.bind(\`C1:t\${i}\`, 'w-main', { channel: 'C1', threadTs: \`t\${i}\` }, { isMain: true });
      }
      await store.save();
      // Add 2 more at the exact same timestamp and trim again; newest entries must stay, oldest evicted.
      store.bind('C1:t55', 'w-main', { channel: 'C1', threadTs: 't55' }, { isMain: true });
      store.bind('C1:t56', 'w-main', { channel: 'C1', threadTs: 't56' }, { isMain: true });
      await store.save();
      return { threads: Object.keys(store.bindings.byThread) };
    } finally {
      Date.now = realNow;
    }
  },
});
`,
  { isScript: true },
);

test('B2: serve delivers JSON frames containing raw U+2028 and U+2029 intact in both directions', async () => {
  const withSeps = 'before\u2028middle\u2029after';
  const plugin = echoHost({
    answer: (method) => {
      if (method === 'test.echo') return { text: withSeps };
      return undefined;
    },
  });

  // Raw U+2028 and U+2029 bytes inside the JSON string (as serde_json emits them).
  const rawFrame1 = `{"jsonrpc":"2.0","id":101,"method":"plugin.echo","params":{"t":"a\u2028b"}}`;
  const rawFrame2 = `{"jsonrpc":"2.0","id":102,"method":"plugin.echo","params":{"t":"c\u2029d"}}`;
  const res1 = await plugin.askRaw(rawFrame1, 101, 2000);
  const res2 = await plugin.askRaw(rawFrame2, 102, 2000);
  assert.equal(res1.text, 'a\u2028b');
  assert.equal(res2.text, 'c\u2029d');

  // Host->plugin response to hostCall carrying raw U+2028 / U+2029 must also settle intact.
  const rt = await plugin.ask('roundtrip', {}, 2000);
  assert.equal(rt.value, withSeps);
});

test('B7: createBridgeStore caps target map by updatedAt so bindings never exceed 256 KB', async () => {
  const MAX_BYTES = 256 * 1024;
  let refused = 0;
  let lastSaved = null;
  const plugin = storeHost({
    answer: (method, params) => {
      if (method === 'storage.get') return { value: null };
      if (method === 'storage.set') {
        const bytes = Buffer.byteLength(JSON.stringify(params.value), 'utf8');
        if (bytes > MAX_BYTES) {
          refused += 1;
          throw new Error('storage entry exceeds 256 KB');
        }
        lastSaved = params.value;
        return { ok: true };
      }
      return undefined;
    },
  });

  const out = await plugin.ask('bindMany', { count: 1500, sessionId: 'w-main' });
  assert.equal(refused, 0);
  assert.equal(out.sessions, 1);
  assert.ok(out.threads <= 50, `expected <= 50 threads kept, got ${out.threads}`);
  assert.ok(lastSaved && Object.keys(lastSaved.byThread).length <= 50);
  // Newest entry should be retained.
  assert.ok(Object.hasOwn(lastSaved.byThread, 'C1:1499.000'));
});

test('B8: failed storage.get retries on subsequent loads and never overwrites stored bindings', async () => {
  const persisted = {
    mainSessionId: 'w-original',
    byThread: {
      'C1:1.0': { sessionId: 'w-original', updatedAt: 100 },
      'C1:2.0': { sessionId: 'w-original', updatedAt: 200 },
    },
    bySession: {
      'w-original': { sessionId: 'w-original', updatedAt: 200 },
    },
  };
  let stored = structuredClone(persisted);
  let failReads = 1;
  let setCalls = 0;

  const plugin = storeHost({
    answer: (method, params) => {
      if (method === 'storage.get' && params?.key === 'bindings') {
        if (failReads > 0) {
          failReads -= 1;
          throw new Error('transient host storage error');
        }
        return { value: structuredClone(stored) };
      }
      if (method === 'storage.set' && params?.key === 'bindings') {
        setCalls += 1;
        stored = structuredClone(params.value);
        return { ok: true };
      }
      return undefined;
    },
  });

  // First call fails storage.get: save must NOT wipe stored bindings!
  await plugin.ask('bindOneAndSave', { key: 'C1:9.9', sessionId: 'w-bad' });
  assert.equal(setCalls, 0, 'must not write over storage when initial load failed');
  assert.equal(stored.mainSessionId, 'w-original');
  assert.deepEqual(Object.keys(stored.byThread).sort(), ['C1:1.0', 'C1:2.0']);

  // Subsequent load retries storage.get and recovers original bindings.
  const loaded = await plugin.ask('load');
  assert.equal(loaded.mainSessionId, 'w-original');
  assert.deepEqual(loaded.threads.sort(), ['C1:1.0', 'C1:2.0']);
});

test('chunkMessage never splits surrogate-pair emojis and preserves indentation on continued lines', () => {
  // Odd maxLen forces a hard cut in the middle of a surrogate pair if sliced naively.
  const emojis = '🚀'.repeat(40);
  const emojiChunks = chunkMessage(emojis, 31, 40);
  assert.ok(emojiChunks.length >= 2);
  for (const chunk of emojiChunks) {
    assert.equal(chunk.isWellFormed(), true, 'chunk must not contain lone surrogates');
    assert.ok(chunk.length <= 31);
  }
  assert.equal(emojiChunks.join(''), emojis);

  // Indented code lines split across chunks must keep their leading spaces.
  const code = [
    '```js',
    'function example() {',
    '    const first = "aaaaaaaaaaaaaaaaaaaaaaaaaaaa";',
    '    const second = "bbbbbbbbbbbbbbbbbbbbbbbbbbbb";',
    '    const third = "cccccccccccccccccccccccccccc";',
    '}',
    '```',
  ].join('\n');
  const codeChunks = chunkMessage(code, 100, 120);
  assert.ok(codeChunks.length >= 2);
  const secondLine = codeChunks[1].split('\n')[1]; // line after reopened ```
  assert.ok(secondLine.startsWith('    '), `expected 4-space indent preserved, got: ${JSON.stringify(secondLine)}`);

  // Review #11: tiny or non-positive maxLen with code fences must terminate cleanly instead of looping infinitely.
  const tinyChunks = chunkMessage('```js\nabcdefghijkl\n```', 3, 6);
  assert.ok(tinyChunks.length >= 1 && tinyChunks.length < 20);
  const zeroChunks = chunkMessage('hello world', 0);
  assert.ok(zeroChunks.length >= 1);
});

test('Review #2: fetchJsonWithRetry retries mid-body timeout/stream errors and rethrows instead of swallowing', async () => {
  const origFetch = globalThis.fetch;
  try {
    // 1. Mid-body TimeoutError triggers retry when retryTransient is true and succeeds on retry.
    let calls = 0;
    globalThis.fetch = async () => {
      calls += 1;
      if (calls === 1) {
        return {
          ok: true,
          status: 200,
          headers: new Headers(),
          async text() {
            throw new DOMException('The operation was aborted due to timeout', 'TimeoutError');
          },
          async json() {
            throw new DOMException('The operation was aborted due to timeout', 'TimeoutError');
          },
        };
      }
      return new Response(JSON.stringify({ ok: true, attempt: calls }), { status: 200 });
    };
    const res = await fetchJsonWithRetry('https://example.test/api', { method: 'GET' }, {
      retryTransient: true,
      maxTransientRetries: 2,
      baseDelayMs: 5,
    });
    assert.equal(calls, 2);
    assert.deepEqual(res.data, { ok: true, attempt: 2 });

    // 2. When retries are disabled (or exhausted), mid-body error must throw rather than returning { resp, data: null }.
    globalThis.fetch = async () => ({
      ok: true,
      status: 200,
      headers: new Headers(),
      async text() {
        throw new Error('ECONNRESET mid-body');
      },
      async json() {
        throw new Error('ECONNRESET mid-body');
      },
    });
    await assert.rejects(
      fetchJsonWithRetry('https://example.test/api', { method: 'POST' }, { retryTransient: false }),
      /ECONNRESET mid-body/,
    );
  } finally {
    globalThis.fetch = origFetch;
  }
});

test('Review #6: trimBindings keeps tie-break order across repeated trims and caps large bySession under 256 KB', async () => {
  const MAX_BYTES = 256 * 1024;
  let refused = 0;
  let lastBytes = 0;
  const plugin = storeHost({
    answer: (method, params) => {
      if (method === 'storage.get') return { value: null };
      if (method === 'storage.set') {
        lastBytes = Buffer.byteLength(JSON.stringify(params.value), 'utf8');
        if (lastBytes > MAX_BYTES) {
          refused += 1;
          throw new Error('storage entry exceeds 256 KB');
        }
        return { ok: true };
      }
      return undefined;
    },
  });

  // Repeated trims at equal timestamps must keep newest entries (t54, t55, t56) and evict oldest (t0..t6).
  const trimmed = await plugin.ask('bindEqualTimestampAndTrim');
  assert.equal(trimmed.threads.length, 50);
  assert.ok(trimmed.threads.includes('C1:t56'), 'must keep newest t56');
  assert.ok(trimmed.threads.includes('C1:t55'), 'must keep newest t55');
  assert.ok(trimmed.threads.includes('C1:t54'), 'must keep previously newest t54');
  assert.equal(trimmed.threads.includes('C1:t5'), false, 'must evict older t5 instead of flipping order');
  assert.equal(trimmed.threads.includes('C1:t6'), false, 'must evict older t6 instead of flipping order');

  // Oversized bySession map (35 sessions x 10 KB = 350 KB > 256 KB) must also be trimmed under budget.
  const plugin2 = storeHost({
    answer: (method, params) => {
      if (method === 'storage.get') return { value: null };
      if (method === 'storage.set') {
        lastBytes = Buffer.byteLength(JSON.stringify(params.value), 'utf8');
        if (lastBytes > MAX_BYTES) {
          refused += 1;
          throw new Error('storage entry exceeds 256 KB');
        }
        return { ok: true };
      }
      return undefined;
    },
  });
  const big = await plugin2.ask('bindSessionsAndSave', { count: 35, padLen: 10000 });
  assert.equal(refused, 0, 'storage.set must never exceed 256 KB even with large bySession records');
  assert.ok(lastBytes <= MAX_BYTES);
  assert.ok(big.sessions.includes('w-main'), 'mainSessionId must be preserved');
  assert.ok(big.sessions.includes('w-s34'), 'newest session must be preserved');
});
