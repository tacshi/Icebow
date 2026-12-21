import { createInterface } from 'node:readline';

const DISCORD_API_URL = (process.env.DISCORD_API_URL || 'https://discord.com/api/v10').replace(/\/+$/, '');
const NOT_CONNECTED_MSG = 'Discord is not connected. Connect your Discord account in Settings → Connectors.';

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

async function requireAuth(requireBot = false) {
  let res;
  try {
    res = await hostCall('auth.get_token', { auth_id: 'discord' });
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (msg === NOT_CONNECTED_MSG || msg.includes('No connected ')) throw new Error(NOT_CONNECTED_MSG);
    throw err instanceof Error ? err : new Error(msg);
  }
  const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
  if (!token) throw new Error(NOT_CONNECTED_MSG);
  if (res.credential === 'api_key') {
    const raw = token.replace(/^bot\s+/i, '').trim();
    return `Bot ${raw}`;
  }
  if (requireBot) {
    throw new Error('Discord channel tools require a Discord Bot token. Connect a Bot token in Settings → Connectors → Discord.');
  }
  return `Bearer ${token}`;
}

async function discordRequest(auth, method, path, body) {
  const headers = { authorization: auth };
  const init = { method, headers, signal: AbortSignal.timeout(10000) };
  if (body !== undefined) {
    headers['content-type'] = 'application/json';
    init.body = JSON.stringify(body);
  }
  const resp = await fetch(`${DISCORD_API_URL}${path}`, init);
  let data = null;
  try {
    data = await resp.json();
  } catch {
    // Handled below.
  }
  if (!resp.ok) {
    const detail = data?.message || '';
    throw new Error(detail ? `Discord API HTTP ${resp.status}: ${detail}` : `Discord API HTTP ${resp.status}`);
  }
  return data;
}

function cleanSnowflake(raw, label) {
  const id = String(raw || '').trim();
  if (!id || id.length > 32 || !/^[0-9]+$/.test(id)) {
    throw new Error(`Invalid Discord ${label}.`);
  }
  return id;
}

async function handleTool(tool, args = {}) {
  const auth = await requireAuth(tool !== 'list_guilds');
  if (tool === 'list_guilds') {
    const guilds = await discordRequest(auth, 'GET', '/users/@me/guilds');
    if (!Array.isArray(guilds) || guilds.length === 0) return { text: 'No Discord servers found.' };
    return { text: guilds.map((g) => `- ${g.name || 'Unnamed'} (${g.id})`).join('\n') };
  }
  if (tool === 'list_channels') {
    const guildId = cleanSnowflake(args.guild_id, 'guild ID');
    const channels = await discordRequest(auth, 'GET', `/guilds/${guildId}/channels`);
    if (!Array.isArray(channels) || channels.length === 0) return { text: 'No channels found.' };
    return { text: channels.map((c) => `- #${c.name || c.id} (${c.id}) [type=${c.type}]`).join('\n') };
  }
  if (tool === 'read_messages') {
    const channelId = cleanSnowflake(args.channel_id, 'channel ID');
    const limit = Math.min(100, Math.max(1, Number.parseInt(args.limit ?? 20, 10) || 20));
    const msgs = await discordRequest(auth, 'GET', `/channels/${channelId}/messages?limit=${limit}`);
    if (!Array.isArray(msgs) || msgs.length === 0) return { text: 'No messages in this channel.' };
    const lines = msgs
      .slice()
      .reverse()
      .map((m) => `- ${m?.author?.username || 'unknown'}: ${m.content || ''}`);
    return { text: lines.join('\n') };
  }
  if (tool === 'post_message') {
    const channelId = cleanSnowflake(args.channel_id, 'channel ID');
    const content = String(args.content || '').trim();
    if (!content) throw new Error('`content` is required.');
    if (content.length > 2000) throw new Error('Discord messages must be 2000 characters or fewer.');
    const created = await discordRequest(auth, 'POST', `/channels/${channelId}/messages`, { content });
    return { text: `Posted Discord message ${created?.id || ''} to channel ${channelId}.` };
  }
  throw new Error(`Unknown discord tool: ${tool}`);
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
