import { hostCall, serve } from './sdk.mjs';

const NOTION_API_URL = (process.env.NOTION_API_URL || 'https://api.notion.com').replace(/\/+$/, '');
const NOTION_VERSION = '2022-06-28';
const NOT_CONNECTED_MSG = 'Notion is not connected. Connect your Notion account in Settings → Connectors.';

async function readAuth() {
  try {
    const res = await hostCall('auth.get_token', { auth_id: 'notion' });
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    return token ? `Bearer ${token}` : null;
  } catch {
    return null;
  }
}

async function requireAuth() {
  try {
    const res = await hostCall('auth.get_token', { auth_id: 'notion' });
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    return `Bearer ${token}`;
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
}

async function notionRequest(auth, method, path, body) {
  const headers = {
    authorization: auth,
    'notion-version': NOTION_VERSION,
  };
  const init = { method, headers, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(`${NOTION_API_URL}${path}`, init);
  let data = null;
  try {
    data = await resp.json();
  } catch {
    // Handled via resp.ok below.
  }
  if (!resp.ok) {
    const detail = data?.message || '';
    throw new Error(detail ? `Notion API HTTP ${resp.status}: ${detail}` : `Notion API HTTP ${resp.status}`);
  }
  return data;
}

function richText(arr) {
  if (!Array.isArray(arr)) return '';
  return arr.map((part) => String(part?.plain_text || '')).join('').trim();
}

function extractTitle(item) {
  if (!item || typeof item !== 'object') return 'Untitled';
  if (item.object === 'database') {
    return richText(item.title) || 'Untitled database';
  }
  const props = item.properties;
  if (props && typeof props === 'object') {
    for (const prop of Object.values(props)) {
      if (prop?.type === 'title') {
        const text = richText(prop.title);
        if (text) return text;
      }
    }
  }
  return 'Untitled page';
}

function renderBlocks(blocks) {
  if (!Array.isArray(blocks)) return '';
  const lines = [];
  for (const block of blocks) {
    const kind = block?.type;
    const payload = kind ? block[kind] : null;
    if (!payload) continue;
    const text = richText(payload.rich_text);
    if (!text) continue;
    if (kind === 'heading_1') lines.push(`# ${text}`);
    else if (kind === 'heading_2') lines.push(`## ${text}`);
    else if (kind === 'heading_3') lines.push(`### ${text}`);
    else if (kind === 'bulleted_list_item') lines.push(`- ${text}`);
    else if (kind === 'numbered_list_item') lines.push(`1. ${text}`);
    else if (kind === 'to_do') lines.push(`- [${payload.checked ? 'x' : ' '}] ${text}`);
    else if (kind === 'quote' || kind === 'callout') lines.push(`> ${text}`);
    else if (kind === 'code') lines.push(`\`\`\`\n${text}\n\`\`\``);
    else lines.push(text);
  }
  return lines.join('\n');
}

function toParagraphBlocks(content) {
  return String(content || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .slice(0, 100)
    .map((line) => ({
      object: 'block',
      type: 'paragraph',
      paragraph: { rich_text: [{ type: 'text', text: { content: line.slice(0, 2000) } }] },
    }));
}

function cleanId(raw, label) {
  const id = String(raw || '').trim();
  if (!id || id.length > 64 || !/^[a-zA-Z0-9-]+$/.test(id)) {
    throw new Error(`Invalid Notion ${label}.`);
  }
  return id;
}

async function searchNotion(auth, query = '', filter = '') {
  const body = { page_size: 10 };
  const q = String(query || '').trim();
  if (q) body.query = q;
  if (filter === 'page' || filter === 'database') {
    body.filter = { property: 'object', value: filter };
  }
  const data = await notionRequest(auth, 'POST', '/v1/search', body);
  return Array.isArray(data?.results) ? data.results : [];
}

async function fetchDatabaseWithContent(auth, id) {
  const db = await notionRequest(auth, 'GET', `/v1/databases/${encodeURIComponent(id)}`);
  const title = extractTitle(db);
  const propNames = db?.properties && typeof db.properties === 'object' ? Object.keys(db.properties) : [];
  let rows = [];
  try {
    const queried = await notionRequest(auth, 'POST', `/v1/databases/${encodeURIComponent(id)}/query`, { page_size: 20 });
    rows = Array.isArray(queried?.results) ? queried.results : [];
  } catch {
    // Database metadata is still useful if querying rows is disallowed.
  }
  const contentLines = [];
  if (propNames.length > 0) contentLines.push(`Properties: ${propNames.join(', ')}`);
  if (rows.length > 0) {
    contentLines.push('Entries:');
    for (const row of rows) {
      const rowTitle = extractTitle(row);
      const rowUrl = row?.url ? ` — ${row.url}` : '';
      contentLines.push(`- ${rowTitle} (${row.id})${rowUrl}`);
    }
  }
  return {
    id,
    kind: 'Database',
    title,
    url: db?.url || '',
    lastEdited: db?.last_edited_time || '',
    content: contentLines.join('\n'),
  };
}

async function fetchPageWithContent(auth, rawId, { allowDatabaseFallback = false } = {}) {
  const id = cleanId(rawId, 'page ID');
  let page;
  try {
    page = await notionRequest(auth, 'GET', `/v1/pages/${encodeURIComponent(id)}`);
  } catch (err) {
    const msg = String(err?.message || '');
    if (allowDatabaseFallback && (msg.includes('is a database') || msg.includes('HTTP 400') || msg.includes('HTTP 404'))) {
      return fetchDatabaseWithContent(auth, id);
    }
    throw err;
  }
  const children = await notionRequest(auth, 'GET', `/v1/blocks/${encodeURIComponent(id)}/children?page_size=50`);
  const title = extractTitle(page);
  const content = renderBlocks(children?.results);
  return { id, kind: 'Page', title, url: page?.url || '', lastEdited: page?.last_edited_time || '', content };
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth();
  if (tool === 'search') {
    const results = await searchNotion(auth, args.query, args.filter);
    if (results.length === 0) return { text: 'No matching Notion pages or databases found.' };
    const lines = results.map((item) => {
      const kind = item.object === 'database' ? 'Database' : 'Page';
      const title = extractTitle(item);
      const url = item.url ? ` — ${item.url}` : '';
      return `- [${kind}] ${title} (${item.id})${url}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'get_page') {
    const page = await fetchPageWithContent(auth, args.page_id);
    const header = [`# ${page.title}`, page.url ? `URL: ${page.url}` : '', page.lastEdited ? `Updated: ${page.lastEdited}` : '']
      .filter(Boolean)
      .join('\n');
    return { text: page.content ? `${header}\n\n${page.content}` : `${header}\n\n(No text blocks)` };
  }
  if (tool === 'append_blocks') {
    const id = cleanId(args.page_id, 'page ID');
    const children = toParagraphBlocks(args.content);
    if (children.length === 0) throw new Error('`content` must contain at least one non-empty line.');
    await notionRequest(auth, 'PATCH', `/v1/blocks/${encodeURIComponent(id)}/children`, { children });
    return { text: `Appended ${children.length} block(s) to Notion page ${id}.` };
  }
  if (tool === 'create_page') {
    const title = String(args.title || '').trim();
    if (!title) throw new Error('`title` is required.');
    const payload = {
      parent: args.parent_page_id === undefined
        ? { workspace: true }
        : { page_id: cleanId(args.parent_page_id, 'parent page ID') },
      properties: { title: { title: [{ text: { content: title.slice(0, 2000) } }] } },
    };
    const children = toParagraphBlocks(args.content);
    if (children.length > 0) payload.children = children;
    const created = await notionRequest(auth, 'POST', '/v1/pages', payload);
    const url = created?.url ? ` (${created.url})` : '';
    const location = created?.parent?.workspace === true ? ' in Private' : '';
    return { text: `Created Notion page "${title}"${location} with id ${created?.id || 'unknown'}${url}.` };
  }
  throw new Error(`Unknown notion tool: ${tool}`);
}

serve({
  tool_call: ({ tool, arguments: args }) => handleTool(tool, args),
  source_query: async ({ query }) => {
    const auth = await readAuth();
    if (!auth) return { items: [] };
    const results = await searchNotion(auth, query || '');
    return {
      items: results.map((item) => ({
        id: String(item.id || ''),
        title: extractTitle(item),
        subtitle: item.object === 'database' ? 'Database' : 'Page',
        url: item.url || '',
      })),
    };
  },
  source_resolve: async (params) => {
    const auth = await readAuth();
    const id = String(params.id || '').trim();
    if (!auth || !id) return {};
    const item = await fetchPageWithContent(auth, id, { allowDatabaseFallback: true });
    const lines = [`Notion ${item.kind || 'Page'}: ${item.title}`];
    if (item.url) lines.push(`URL: ${item.url}`);
    if (item.content) lines.push('', item.content);
    return {
      prepend_context: lines.join('\n'),
      link: { title: item.title, kind_label: 'Notion', url: item.url },
    };
  },
});
