import { createInterface } from 'node:readline';

const SLACK_API_URL = (process.env.SLACK_API_URL || 'https://slack.com/api').replace(/\/+$/, '');
const NOT_CONNECTED_MSG = 'Slack is not connected. Connect your Slack account in Settings → Connectors.';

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

async function requireAuth() {
  try {
    const res = await hostCall('auth.get_token', { auth_id: 'slack' });
    const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
    if (!token) throw new Error(NOT_CONNECTED_MSG);
    return `Bearer ${token}`;
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
}

async function slackRequest(auth, method, path, body) {
  const headers = { authorization: auth };
  const init = { method, headers, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    headers['content-type'] = 'application/json; charset=utf-8';
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(`${SLACK_API_URL}${path}`, init);
  let data = null;
  try {
    data = await resp.json();
  } catch {
    // Handled below.
  }
  if (!resp.ok) {
    throw new Error(`Slack API HTTP ${resp.status}`);
  }
  if (data?.ok !== true) {
    const needed = data?.needed ? ` (needed: ${data.needed})` : '';
    throw new Error(`Slack API error: ${data?.error || 'unknown_error'}${needed}`);
  }
  return data;
}

function cleanChannel(raw) {
  const id = String(raw || '').trim();
  if (!id || id.length > 32 || !/^[A-Za-z0-9_-]+$/.test(id)) {
    throw new Error('Invalid Slack channel ID.');
  }
  return id;
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth();
  if (tool === 'list_channels') {
    const limit = Math.min(200, Math.max(1, Number.parseInt(args.limit ?? 100, 10) || 100));
    let data;
    try {
      data = await slackRequest(
        auth,
        'GET',
        `/conversations.list?types=public_channel,private_channel&exclude_archived=true&limit=${limit}`,
      );
    } catch (err) {
      if (String(err?.message || '').includes('missing_scope')) {
        data = await slackRequest(
          auth,
          'GET',
          `/conversations.list?types=public_channel&exclude_archived=true&limit=${limit}`,
        );
      } else {
        throw err;
      }
    }
    const q = String(args.query || '').trim().toLowerCase();
    const channels = (Array.isArray(data.channels) ? data.channels : []).filter((c) => {
      if (!q) return true;
      const name = String(c?.name || '').toLowerCase();
      const topic = String(c?.topic?.value || '').toLowerCase();
      return name.includes(q) || topic.includes(q);
    });
    if (channels.length === 0) return { text: 'No matching Slack channels found.' };
    const lines = channels.map((c) => {
      const prefix = c.is_private ? '[private] #' : '#';
      const topic = c?.topic?.value ? ` — ${c.topic.value}` : '';
      return `- ${prefix}${c.name} (${c.id})${topic}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'read_messages') {
    const channel = cleanChannel(args.channel);
    const limit = Math.min(100, Math.max(1, Number.parseInt(args.limit ?? 20, 10) || 20));
    const data = await slackRequest(
      auth,
      'GET',
      `/conversations.history?channel=${encodeURIComponent(channel)}&limit=${limit}`,
    );
    const msgs = Array.isArray(data.messages) ? data.messages.slice().reverse() : [];
    if (msgs.length === 0) return { text: 'No messages in this channel.' };
    const lines = msgs.map((m) => {
      const who = m.user || m.bot_id || 'unknown';
      return `- [${m.ts || ''}] ${who}: ${m.text || ''}`;
    });
    return { text: lines.join('\n') };
  }
  if (tool === 'post_message') {
    const channel = cleanChannel(args.channel);
    const text = String(args.text || '').trim();
    if (!text) throw new Error('`text` is required.');
    const body = { channel, text };
    if (args.thread_ts) body.thread_ts = String(args.thread_ts).trim();
    const data = await slackRequest(auth, 'POST', '/chat.postMessage', body);
    return { text: `Posted message to ${channel} (ts=${data.ts || ''}).` };
  }
  if (tool === 'search_messages') {
    const q = String(args.query || '').trim();
    if (!q) throw new Error('`query` is required.');
    const count = Math.min(50, Math.max(1, Number.parseInt(args.count ?? 20, 10) || 20));
    const data = await slackRequest(
      auth,
      'GET',
      `/search.messages?query=${encodeURIComponent(q)}&count=${count}`,
    );
    const matches = Array.isArray(data?.messages?.matches) ? data.messages.matches : [];
    if (matches.length === 0) return { text: 'No matching Slack messages found.' };
    const lines = matches.map((m) => {
      const ch = m?.channel?.name ? `#${m.channel.name}` : m?.channel?.id || '';
      const who = m.username || m.user || 'unknown';
      return `- [${ch}] ${who}: ${m.text || ''}`;
    });
    return { text: lines.join('\n') };
  }
  throw new Error(`Unknown slack tool: ${tool}`);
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
