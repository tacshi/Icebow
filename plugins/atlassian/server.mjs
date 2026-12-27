import { createInterface } from 'node:readline';

const NOT_CONNECTED_MSG = 'Atlassian is not connected. Connect your Atlassian account in Settings → Connectors.';
const NO_SITE_MSG = 'Set your Atlassian Site URL (e.g. https://your-team.atlassian.net) in Settings → Plugins → Atlassian.';
const ATLASSIAN_API_URL = (process.env.ATLASSIAN_API_URL || 'https://api.atlassian.com').replace(/\/+$/, '');

let nextRpcId = 1;
const pendingHostCalls = new Map();
let cachedConfig = { site_url: '' };
let cachedResources = null;

function hostCall(method, params, timeoutMs = 30000) {
  return new Promise((resolve, reject) => {
    if (stdinClosed) {
      reject(new Error('Host stdin closed'));
      return;
    }
    const id = nextRpcId++;
    const timer = setTimeout(() => {
      if (pendingHostCalls.delete(id)) {
        reject(new Error(`Host RPC ${method} timed out`));
      }
    }, timeoutMs);
    pendingHostCalls.set(id, {
      resolve: (val) => {
        clearTimeout(timer);
        resolve(val);
      },
      reject: (err) => {
        clearTimeout(timer);
        reject(err);
      },
    });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

async function refreshConfig() {
  try {
    const res = await hostCall('config.get', {});
    if (res?.config && typeof res.config === 'object') {
      cachedConfig = { ...cachedConfig, ...res.config };
    }
  } catch {
    // Keep cached config.
  }
}

function configuredSiteUrl() {
  const raw = String(process.env.ATLASSIAN_SITE_URL || cachedConfig.site_url || '').trim().replace(/\/+$/, '');
  if (!raw) return '';
  let parsed;
  try {
    parsed = new URL(raw);
  } catch {
    throw new Error('Atlassian Site URL is not a valid URL.');
  }
  if (parsed.username || parsed.password) {
    throw new Error('Atlassian Site URL must not include embedded credentials.');
  }
  const isHttps = parsed.protocol === 'https:';
  const allowLocalHttp =
    process.env.ICEBOW_ALLOW_LOCAL_ATLASSIAN === '1' ||
    (typeof process.env.ATLASSIAN_API_URL === 'string' && process.env.ATLASSIAN_API_URL.startsWith('http://'));
  const isLocalHttp =
    allowLocalHttp &&
    parsed.protocol === 'http:' &&
    (parsed.hostname === '127.0.0.1' || parsed.hostname === 'localhost');
  if (!isHttps && !isLocalHttp) {
    throw new Error('Atlassian Site URL must start with https://.');
  }
  const cleanPath = parsed.pathname.replace(/\/+$/, '');
  return `${parsed.origin}${cleanPath}`;
}

async function requireAuth(scopes = []) {
  try {
    const params = scopes.length > 0 ? { auth_id: 'atlassian', scopes } : { auth_id: 'atlassian' };
    const res = await hostCall('auth.get_token', params);
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    if (res.credential === 'api_key') {
      if (token.includes(':')) {
        const idx = token.indexOf(':');
        const email = token.slice(0, idx).trim();
        const secret = token.slice(idx + 1).trim();
        return { header: `Basic ${Buffer.from(`${email}:${secret}`, 'utf8').toString('base64')}`, isOAuth: false, isBearerPat: false, token };
      }
      return { header: `Bearer ${token}`, isOAuth: false, isBearerPat: true, token };
    }
    return { header: `Bearer ${token}`, isOAuth: true, isBearerPat: false, token };
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
}

async function resolveBases(auth) {
  const configured = configuredSiteUrl();
  if (!auth.isOAuth) {
    if (!configured) throw new Error(NO_SITE_MSG);
    return { jira: configured, confluence: configured, web: configured };
  }
  if (!cachedResources || cachedResources.token !== auth.token) {
    const list = await atlassianRequest(ATLASSIAN_API_URL, auth.header, 'GET', '/oauth/token/accessible-resources');
    cachedResources = { token: auth.token, list: Array.isArray(list) ? list : [] };
  }
  const sites = cachedResources.list.filter((s) => s && typeof s.id === 'string' && s.id.trim());
  if (sites.length === 0) {
    throw new Error('No accessible Atlassian sites were granted to this OAuth token. Reconnect Atlassian and pick a site.');
  }
  let chosen = null;
  if (configured) {
    let wantOrigin = configured.toLowerCase();
    try {
      wantOrigin = new URL(configured).origin.toLowerCase();
    } catch {
      // Already validated in configuredSiteUrl.
    }
    chosen = sites.find((s) => {
      const candidate = String(s.url || '').trim().replace(/\/+$/, '').toLowerCase();
      return candidate === configured.toLowerCase() || candidate === wantOrigin;
    });
    if (!chosen) {
      throw new Error(`Atlassian Site URL ${configured} is not among the sites authorized for this connection.`);
    }
  } else if (sites.length === 1) {
    chosen = sites[0];
  } else {
    const names = sites.map((s) => s.url || s.name || s.id).join(', ');
    throw new Error(`Multiple Atlassian sites are accessible (${names}). ${NO_SITE_MSG}`);
  }
  const id = encodeURIComponent(chosen.id.trim());
  const web = String(chosen.url || configured).trim().replace(/\/+$/, '');
  return {
    jira: `${ATLASSIAN_API_URL}/ex/jira/${id}`,
    confluence: `${ATLASSIAN_API_URL}/ex/confluence/${id}`,
    web,
  };
}

async function atlassianRequest(base, auth, method, path, body) {
  const baseUrl = new URL(base);
  const targetUrl = new URL(String(path || ''), base.endsWith('/') ? base : `${base}/`);
  if (targetUrl.origin !== baseUrl.origin) {
    throw new Error('Refusing to send Atlassian credentials to a different origin.');
  }
  const headers = { authorization: auth, accept: 'application/json' };
  const init = { method, headers, redirect: 'error', signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(targetUrl.toString(), init);
  let data = null;
  try {
    data = await resp.json();
  } catch {
    // Handled below.
  }
  if (!resp.ok) {
    const detail = data?.errorMessages?.[0] || data?.message || '';
    throw new Error(detail ? `Atlassian API HTTP ${resp.status}: ${detail}` : `Atlassian API HTTP ${resp.status}`);
  }
  return data;
}

function cleanKey(raw, label) {
  const key = String(raw || '').trim();
  if (!key || key.length > 64 || !/^[A-Za-z0-9_-]+$/.test(key)) {
    throw new Error(`Invalid Atlassian ${label}.`);
  }
  return key;
}

function flattenAdf(node, out = []) {
  if (!node) return out;
  if (typeof node === 'string') {
    out.push(node);
    return out;
  }
  if (typeof node.text === 'string') out.push(node.text);
  if (Array.isArray(node.content)) {
    for (const child of node.content) flattenAdf(child, out);
    if (node.type === 'paragraph' || node.type === 'heading' || node.type === 'listItem') out.push('\n');
  }
  return out;
}

function toAdf(text) {
  const paragraphs = String(text || '')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => ({ type: 'paragraph', content: [{ type: 'text', text: line }] }));
  return { type: 'doc', version: 1, content: paragraphs };
}

async function handleTool(tool, args = {}) {
  await refreshConfig();
  const toolScopes =
    tool === 'create_issue'
      ? ['write:jira-work']
      : tool === 'search_confluence'
        ? ['search:confluence']
        : ['read:jira-work'];
  const auth = await requireAuth(toolScopes);
  const bases = await resolveBases(auth);
  if (tool === 'search_issues') {
    const rawJql = String(args.jql || '').trim();
    const jql = !rawJql
      ? 'updated >= -30d ORDER BY updated DESC'
      : /^order\s+by\b/i.test(rawJql)
        ? `updated >= -30d ${rawJql}`
        : rawJql;
    const max = Math.min(50, Math.max(1, Number.parseInt(args.max_results ?? 20, 10) || 20));
    const data = await atlassianRequest(
      bases.jira,
      auth.header,
      'GET',
      `/rest/api/3/search/jql?jql=${encodeURIComponent(jql)}&maxResults=${max}&fields=summary,status,priority,assignee`,
    );
    const issues = Array.isArray(data?.issues) ? data.issues : [];
    if (issues.length === 0) return { text: 'No matching Jira issues found.' };
    const lines = issues.map((i) => {
      const f = i.fields || {};
      const status = f.status?.name || 'Unknown';
      const who = f.assignee?.displayName ? ` · ${f.assignee.displayName}` : '';
      return `- ${i.key}: ${f.summary || '(No summary)'} [${status}${who}]`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'get_issue') {
    const key = cleanKey(args.issue_key, 'issue key');
    const issue = await atlassianRequest(
      bases.jira,
      auth.header,
      'GET',
      `/rest/api/3/issue/${encodeURIComponent(key)}?fields=summary,status,priority,assignee,description`,
    );
    const f = issue?.fields || {};
    const header = [
      `# ${issue?.key || key}: ${f.summary || ''}`,
      f.status?.name ? `Status: ${f.status.name}` : '',
      f.priority?.name ? `Priority: ${f.priority.name}` : '',
      f.assignee?.displayName ? `Assignee: ${f.assignee.displayName}` : '',
    ]
      .filter(Boolean)
      .join('\n');
    const desc = flattenAdf(f.description).join('').trim();
    return { text: desc ? `${header}\n\n${desc}` : header };
  }
  if (tool === 'create_issue') {
    const projectKey = cleanKey(args.project_key, 'project key');
    const summary = String(args.summary || '').trim();
    if (!summary) throw new Error('`summary` is required.');
    const issueType = String(args.issue_type || 'Task').trim() || 'Task';
    const fields = { project: { key: projectKey }, summary, issuetype: { name: issueType } };
    if (args.description && String(args.description).trim()) {
      fields.description = toAdf(args.description);
    }
    const created = await atlassianRequest(bases.jira, auth.header, 'POST', '/rest/api/3/issue', { fields });
    return { text: `Created Jira issue ${created?.key || created?.id || ''}.` };
  }
  if (tool === 'search_confluence') {
    const rawCql = String(args.cql || '').trim();
    const query = String(args.query || '').trim();
    const cql = rawCql || (query ? `text ~ "${query.replace(/\\/g, '\\\\').replace(/"/g, '\\"')}"` : 'type = page ORDER BY lastmodified DESC');
    const limit = Math.min(50, Math.max(1, Number.parseInt(args.limit ?? 15, 10) || 15));
    const searchQuery = `cql=${encodeURIComponent(cql)}&limit=${limit}`;
    let data;
    try {
      data = await atlassianRequest(bases.confluence, auth.header, 'GET', `/wiki/rest/api/content/search?${searchQuery}`);
    } catch (err) {
      if (auth.isBearerPat && String(err?.message || '').includes('HTTP 404')) {
        data = await atlassianRequest(bases.confluence, auth.header, 'GET', `/rest/api/content/search?${searchQuery}`);
      } else {
        throw err;
      }
    }
    const results = Array.isArray(data?.results) ? data.results : [];
    if (results.length === 0) return { text: 'No matching Confluence pages found.' };
    const linkBase = String(data?._links?.base || `${bases.web}/wiki`).replace(/\/+$/, '');
    const lines = results.map((r) => {
      const link = r?._links?.webui ? ` — ${linkBase}${r._links.webui}` : '';
      return `- ${r.title || 'Untitled'} (${r.id})${link}`;
    });
    return { text: lines.join('\n') };
  }
  throw new Error(`Unknown atlassian tool: ${tool}`);
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
let inFlight = 0;
let stdinClosed = false;
const rejectAllPendingHostCalls = () => {
  for (const [id, pending] of Array.from(pendingHostCalls.entries())) {
    pendingHostCalls.delete(id);
    pending.reject(new Error('Host stdin closed'));
  }
};
const maybeExit = () => {
  if (stdinClosed && inFlight === 0) process.exit(0);
};
rl.on('close', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
  maybeExit();
});
process.stdin.on('end', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
  maybeExit();
});

rl.on('line', async (line) => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  if (!frame.method) {
    if (frame.id != null && pendingHostCalls.has(frame.id)) {
      const pending = pendingHostCalls.get(frame.id);
      pendingHostCalls.delete(frame.id);
      if (frame.error) pending.reject(new Error(frame.error.message || 'Host RPC error'));
      else pending.resolve(frame.result);
    }
    return;
  }
  inFlight += 1;
  const hasId = frame.id !== undefined && frame.id !== null;
  const reply = (result) => {
    if (hasId) process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: frame.id, result }) + '\n');
  };
  const fail = (err) => {
    if (!hasId) return;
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
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ protocol: 'icebow-plugin/1' });
    } else if (frame.method === 'plugin.config_changed') {
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ ok: true });
    } else if (frame.method === 'plugin.tool_call') {
      reply(await handleTool(frame.params?.tool, frame.params?.arguments));
    } else if (frame.method === 'plugin.shutdown') {
      reply({ ok: true });
      process.exit(0);
    } else {
      reply({ ok: true });
    }
  } catch (err) {
    fail(err);
  } finally {
    inFlight -= 1;
    maybeExit();
  }
});
