import { createInterface } from 'node:readline';

const FIGMA_API_URL = (process.env.FIGMA_API_URL || 'https://api.figma.com').replace(/\/+$/, '');
const NOT_CONNECTED_MSG = 'Figma is not connected. Connect your Figma account in Settings → Connectors.';

let nextRpcId = 1;
const pendingHostCalls = new Map();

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

async function requireAuthHeaders(scopes = []) {
  try {
    const params = scopes.length > 0 ? { auth_id: 'figma', scopes } : { auth_id: 'figma' };
    const res = await hostCall('auth.get_token', params);
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    return res.credential === 'api_key' ? { 'x-figma-token': token } : { authorization: `Bearer ${token}` };
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
}

async function figmaRequest(authHeaders, method, path, body) {
  const headers = { ...authHeaders };
  const init = { method, headers, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(`${FIGMA_API_URL}${path}`, init);
  let data = null;
  try {
    data = await resp.json();
  } catch {
    // Handled via resp.ok below.
  }
  if (!resp.ok) {
    const detail = data?.err || data?.message || '';
    throw new Error(detail ? `Figma API HTTP ${resp.status}: ${detail}` : `Figma API HTTP ${resp.status}`);
  }
  return data;
}

function extractFileKey(raw) {
  const trimmed = String(raw || '').trim();
  const branchMatch = trimmed.match(
    /figma\.com\/(?:file|design|board|proto|slides|deck)\/[A-Za-z0-9_-]+\/branch\/([A-Za-z0-9_-]+)/i,
  );
  const match = branchMatch || trimmed.match(/figma\.com\/(?:file|design|board|proto|slides|deck)\/([A-Za-z0-9_-]+)/i);
  const key = match ? match[1] : trimmed;
  if (!key || key.length > 128 || !/^[A-Za-z0-9_-]+$/.test(key)) {
    throw new Error('Invalid Figma file key or URL.');
  }
  return key;
}

function cleanId(raw, label) {
  const id = String(raw || '').trim();
  if (!id || id.length > 64 || !/^[A-Za-z0-9_-]+$/.test(id)) {
    throw new Error(`Invalid Figma ${label}.`);
  }
  return id;
}

function summarizeNodes(nodes, indent = 0, maxIndent = 1, lines = []) {
  if (!Array.isArray(nodes)) return lines;
  const pad = '  '.repeat(indent);
  for (const node of nodes.slice(0, 60)) {
    lines.push(`${pad}- ${node.name || '(unnamed)'} [${node.type || 'NODE'}] (${node.id || ''})`);
    if (Array.isArray(node.children) && node.children.length > 0 && indent < maxIndent) {
      summarizeNodes(node.children, indent + 1, maxIndent, lines);
    }
  }
  return lines;
}

async function handleTool(tool, args = {}) {
  const toolScopes =
    tool === 'get_comments'
      ? ['file_comments:read']
      : tool === 'post_comment'
        ? ['file_comments:write']
        : tool === 'get_team_projects' || tool === 'get_project_files'
          ? ['projects:read']
          : ['file_content:read'];
  const auth = await requireAuthHeaders(toolScopes);
  if (tool === 'get_file') {
    const key = extractFileKey(args.file_key);
    const depth = Math.min(4, Math.max(1, Number.parseInt(args.depth ?? 2, 10) || 2));
    const file = await figmaRequest(auth, 'GET', `/v1/files/${encodeURIComponent(key)}?depth=${depth}`);
    const header = [
      `# ${file?.name || key}`,
      `Key: ${key}`,
      file?.version ? `Version: ${file.version}` : '',
      file?.lastModified ? `Last modified: ${file.lastModified}` : '',
    ]
      .filter(Boolean)
      .join('\n');
    const tree = summarizeNodes(file?.document?.children, 0, Math.max(0, depth - 1));
    return { text: tree.length > 0 ? `${header}\n\nPages & nodes:\n${tree.join('\n')}` : header };
  }
  if (tool === 'get_comments') {
    const key = extractFileKey(args.file_key);
    const data = await figmaRequest(auth, 'GET', `/v1/files/${encodeURIComponent(key)}/comments`);
    const comments = Array.isArray(data?.comments) ? data.comments : [];
    if (comments.length === 0) return { text: 'No comments on this Figma file.' };
    const lines = comments.map((c) => {
      const who = c?.user?.handle || 'Unknown';
      const resolved = c?.resolved_at ? ' [resolved]' : '';
      const reply = c?.parent_id ? ` (reply to ${c.parent_id})` : '';
      return `- ${who}${reply}${resolved} (${c?.id || ''}): ${c?.message || ''}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'post_comment') {
    const key = extractFileKey(args.file_key);
    const message = String(args.message || '').trim();
    if (!message) throw new Error('`message` is required.');
    const body = { message };
    if (args.comment_id) body.comment_id = cleanId(args.comment_id, 'comment ID');
    const created = await figmaRequest(auth, 'POST', `/v1/files/${encodeURIComponent(key)}/comments`, body);
    return { text: `Posted Figma comment ${created?.id || ''} on file ${key}.` };
  }
  if (tool === 'get_team_projects') {
    const teamId = cleanId(args.team_id, 'team ID');
    const data = await figmaRequest(auth, 'GET', `/v1/teams/${encodeURIComponent(teamId)}/projects`);
    const projects = Array.isArray(data?.projects) ? data.projects : [];
    if (projects.length === 0) return { text: 'No projects found for that team.' };
    return { text: projects.map((p) => `- ${p.name || 'Untitled'} (${p.id})`).join('\n') };
  }
  if (tool === 'get_project_files') {
    const projectId = cleanId(args.project_id, 'project ID');
    const data = await figmaRequest(auth, 'GET', `/v1/projects/${encodeURIComponent(projectId)}/files`);
    const files = Array.isArray(data?.files) ? data.files : [];
    if (files.length === 0) return { text: 'No files found in that project.' };
    return {
      text: files
        .map((f) => `- ${f.name || 'Untitled'} (${f.key})${f.last_modified ? ` — ${f.last_modified}` : ''}`)
        .join('\n'),
    };
  }
  throw new Error(`Unknown figma tool: ${tool}`);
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
      reply({ protocol: 'icebow-plugin/1' });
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
