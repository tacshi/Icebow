import { hostCall, serve } from './sdk.mjs';

const FIGMA_API_URL = (process.env.FIGMA_API_URL || 'https://api.figma.com').replace(/\/+$/, '');
const NOT_CONNECTED_MSG = 'Figma is not connected. Connect your Figma account in Settings → Connectors.';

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
    const said = detail ? `Figma API HTTP ${resp.status}: ${detail}` : `Figma API HTTP ${resp.status}`;
    throw Object.assign(new Error(said), { status: resp.status });
  }
  return data;
}

/**
 * Reads a folder listing. Figma calls projects folders since its v2 API, which needs
 * `folders:read`; a token made before that has `projects:read`, which only the v1 path takes.
 */
async function figmaFolderRequest(authHeaders, path, formerPath) {
  try {
    return await figmaRequest(authHeaders, 'GET', path);
  } catch (err) {
    if (err?.status !== 403 && err?.status !== 404) throw err;
    try {
      return await figmaRequest(authHeaders, 'GET', formerPath);
    } catch {
      throw err;
    }
  }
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
          ? ['folders:read']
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
    const team = encodeURIComponent(teamId);
    const data = await figmaFolderRequest(auth, `/v2/teams/${team}/folders`, `/v1/teams/${team}/projects`);
    const folders = data?.folders ?? data?.projects ?? [];
    if (folders.length === 0) return { text: 'No folders found for that team.' };
    return { text: folders.map((f) => `- ${f.name || 'Untitled'} (${f.id})`).join('\n') };
  }
  if (tool === 'get_project_files') {
    const folder = encodeURIComponent(cleanId(args.project_id, 'folder ID'));
    const data = await figmaFolderRequest(auth, `/v2/folders/${folder}/files`, `/v1/projects/${folder}/files`);
    const files = Array.isArray(data?.files) ? data.files : [];
    if (files.length === 0) return { text: 'No files found in that folder.' };
    return {
      text: files
        .map((f) => `- ${f.name || 'Untitled'} (${f.key})${f.last_modified ? ` — ${f.last_modified}` : ''}`)
        .join('\n'),
    };
  }
  throw new Error(`Unknown figma tool: ${tool}`);
}

serve({
  tool_call: ({ tool, arguments: args }) => handleTool(tool, args),
});
