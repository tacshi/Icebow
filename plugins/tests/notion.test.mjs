// Regression tests for plugins/notion/server.mjs:
// B17 (rich_text surrogate-safe splitting >2000 chars, batching >100 blocks, get_page pagination + truncation notice),
// and distinguishing transient auth errors from not connected.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createMockServer, createPluginHost } from './host.mjs';

const notionHost = createPluginHost('notion');

test('B17: append_blocks batches >100 blocks and create_page splits >2000-char lines without splitting emojis', async () => {
  const patchBatches = [];
  const createPayloads = [];
  const mock = await createMockServer({
    onHttp: (req, res, { bodyJson }) => {
      res.writeHead(200, { 'content-type': 'application/json' });
      if (req.method === 'PATCH' && req.url.endsWith('/children')) {
        patchBatches.push(bodyJson.children);
        res.end(JSON.stringify({ results: [] }));
        return;
      }
      if (req.method === 'POST' && req.url === '/v1/pages') {
        createPayloads.push(bodyJson);
        res.end(JSON.stringify({ id: 'page-new-1', url: 'https://notion.so/page-new-1', parent: { workspace: true } }));
        return;
      }
      res.end(JSON.stringify({}));
    },
  });

  try {
    const plugin = notionHost({
      env: { NOTION_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'ntn-tok', credential: 'oauth' };
        return undefined;
      },
    });

    // 150 lines must be appended across 2 batches (100 + 50), not truncated to 100!
    const lines150 = Array.from({ length: 150 }, (_, i) => `Line ${i + 1}`).join('\n');
    const appendRes = await plugin.ask('tool_call', {
      tool: 'append_blocks',
      arguments: { page_id: 'abc12345', content: lines150 },
    });
    assert.equal(patchBatches.length, 2, '150 blocks must be sent in 2 batches of <=100');
    assert.equal(patchBatches[0].length, 100);
    assert.equal(patchBatches[1].length, 50);
    assert.match(appendRes.text, /Appended 150 block\(s\)/);

    // A 5000-char line with an emoji right at UTF-16 index 1999..2000 must preserve all text and keep valid surrogates!
    patchBatches.length = 0;
    const longEmojiLine = `${'a'.repeat(1999)}🚀${'b'.repeat(2999)}`;
    await plugin.ask('tool_call', {
      tool: 'create_page',
      arguments: { title: 'Long Content', content: longEmojiLine },
    });
    assert.equal(createPayloads.length, 1);
    const richTextItems = createPayloads[0].children[0].paragraph.rich_text;
    assert.ok(richTextItems.length >= 3, `expected >= 3 rich_text items, got ${richTextItems.length}`);
    for (const item of richTextItems) {
      assert.equal(item.text.content.isWellFormed(), true, 'rich_text chunk must not split surrogate pair');
      assert.ok(item.text.content.length <= 2000);
    }
    assert.equal(richTextItems.map((i) => i.text.content).join(''), longEmojiLine);
  } finally {
    await mock.close();
  }
});

test('B17: get_page paginates block children via next_cursor and notes truncation past page cap', async () => {
  let totalPages = 3;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      const url = new URL(req.url, mock.httpUrl);
      res.writeHead(200, { 'content-type': 'application/json' });
      if (url.pathname.startsWith('/v1/pages/')) {
        res.end(
          JSON.stringify({
            id: 'pg-1',
            url: 'https://notion.so/pg-1',
            properties: { title: { type: 'title', title: [{ plain_text: 'Big Spec' }] } },
          }),
        );
        return;
      }
      if (url.pathname.includes('/children')) {
        const pageNum = Number(url.searchParams.get('start_cursor') || '1');
        const hasMore = pageNum < totalPages;
        res.end(
          JSON.stringify({
            results: [
              {
                type: 'paragraph',
                paragraph: { rich_text: [{ plain_text: `Paragraph from page ${pageNum}` }] },
              },
            ],
            has_more: hasMore,
            next_cursor: hasMore ? String(pageNum + 1) : null,
          }),
        );
        return;
      }
      res.end(JSON.stringify({}));
    },
  });

  try {
    const plugin = notionHost({
      env: { NOTION_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'ntn-tok', credential: 'oauth' };
        return undefined;
      },
    });

    // 3 pages -> all 3 pages fetched completely without truncation notice.
    const full = await plugin.ask('tool_call', { tool: 'get_page', arguments: { page_id: 'pg-1' } });
    assert.match(full.text, /Paragraph from page 1/);
    assert.match(full.text, /Paragraph from page 2/);
    assert.match(full.text, /Paragraph from page 3/);
    assert.doesNotMatch(full.text, /truncated/i);

    // 50 pages exceeds the bounded cap -> returns partial content AND clearly notes truncation.
    totalPages = 50;
    const capped = await plugin.ask('tool_call', { tool: 'get_page', arguments: { page_id: 'pg-1' } });
    assert.match(capped.text, /Paragraph from page 1/);
    assert.match(capped.text, /truncated/i);
  } finally {
    await mock.close();
  }
});

test('Notion distinguishes transient auth errors from not connected in source_query', async () => {
  let mode = 'not_connected';
  const plugin = notionHost({
    answer: (method) => {
      if (method === 'auth.get_token') {
        if (mode === 'not_connected') throw new Error('No connected `notion` account found.');
        throw new Error('Connector token refresh failed (503)');
      }
      return undefined;
    },
  });

  const unconn = await plugin.ask('source_query', { prefix: 'notion', query: 'spec' });
  assert.deepEqual(unconn, { items: [] });

  mode = 'transient';
  await assert.rejects(
    plugin.ask('source_query', { prefix: 'notion', query: 'spec' }),
    /Connector token refresh failed \(503\)/,
  );
});

test('Review #16: Notion retries 429 on batched writes and reports created page ID + progress if a later batch fails', async () => {
  let patchAttempts = 0;
  let failSecondBatch = false;
  const mock = await createMockServer({
    onHttp: (req, res) => {
      if (req.method === 'POST' && req.url === '/v1/pages') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ id: 'page-batch-42', url: 'https://notion.so/page-batch-42', parent: { workspace: true } }));
        return;
      }
      if (req.method === 'PATCH' && req.url.endsWith('/children')) {
        patchAttempts += 1;
        if (patchAttempts === 1) {
          res.writeHead(429, { 'content-type': 'application/json', 'retry-after': '0.05' });
          res.end(JSON.stringify({ message: 'rate limited' }));
          return;
        }
        if (failSecondBatch) {
          res.writeHead(500, { 'content-type': 'application/json' });
          res.end(JSON.stringify({ message: 'internal failure' }));
          return;
        }
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ results: [] }));
        return;
      }
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({}));
    },
  });

  try {
    const plugin = notionHost({
      env: { NOTION_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'ntn-tok', credential: 'oauth' };
        return undefined;
      },
    });

    const lines150 = Array.from({ length: 150 }, (_, i) => `Row ${i + 1}`).join('\n');
    // First test: 429 on batch 2 retries cleanly and succeeds!
    const created = await plugin.ask('tool_call', {
      tool: 'create_page',
      arguments: { title: 'Rate Limited Batch', content: lines150 },
    });
    assert.match(created.text, /page-batch-42/);
    assert.equal(patchAttempts, 2, 'must retry 429 on batched PATCH');

    // Second test: hard 500 on batch 2 reports the created page ID and 100/150 block progress.
    patchAttempts = 1; // skip 429 branch
    failSecondBatch = true;
    await assert.rejects(
      plugin.ask('tool_call', {
        tool: 'create_page',
        arguments: { title: 'Partial Failure', content: lines150 },
      }),
      /page-batch-42.*100\/150|100\/150.*page-batch-42/,
    );
  } finally {
    await mock.close();
  }
});
