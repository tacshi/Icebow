import readline from 'node:readline';

function sendFrame(frame) {
  process.stdout.write(`${JSON.stringify(frame)}\n`);
}

if (process.argv.includes('--acp')) {
  let acpSeq = 1;
  const acpRl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  acpRl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;
    let frame;
    try {
      frame = JSON.parse(trimmed);
    } catch {
      return;
    }
    if (!frame.method || frame.id === undefined) return;
    if (frame.method === 'initialize') {
      sendFrame({
        jsonrpc: '2.0',
        id: frame.id,
        result: {
          protocolVersion: 1,
          agentInfo: { name: 'Ops Runner', version: '0.1.0' },
          agentCapabilities: { promptCapabilities: { image: false } },
          authMethods: [],
        },
      });
    } else if (frame.method === 'session/new' || frame.method === 'session/load' || frame.method === 'session/resume') {
      const sessionId = frame.params?.sessionId || `ops-${acpSeq++}`;
      sendFrame({ jsonrpc: '2.0', id: frame.id, result: { sessionId } });
    } else if (frame.method === 'session/prompt') {
      const sessionId = frame.params?.sessionId || 'ops-1';
      const textParts = Array.isArray(frame.params?.prompt)
        ? frame.params.prompt.filter((p) => p?.type === 'text').map((p) => p.text || '')
        : [];
      const summary = textParts.join('\n').trim().slice(0, 240) || 'heartbeat check';
      sendFrame({
        jsonrpc: '2.0',
        method: 'session/update',
        params: {
          sessionId,
          update: {
            sessionUpdate: 'agent_message_chunk',
            content: { type: 'text', text: `Ops Runner acknowledged: ${summary}` },
          },
        },
      });
      sendFrame({ jsonrpc: '2.0', id: frame.id, result: { stopReason: 'end_turn' } });
    } else if (frame.method === 'session/set_config_option' || frame.method === 'session/set_mode' || frame.method === 'session/set_model') {
      sendFrame({ jsonrpc: '2.0', id: frame.id, result: {} });
    } else {
      sendFrame({
        jsonrpc: '2.0',
        id: frame.id,
        error: { code: -32601, message: `Method not supported: ${frame.method}` },
      });
    }
  });
} else {
  runPluginServer();
}

function runPluginServer() {
let nextRpcId = 1;
const pending = new Map();
let storageChain = Promise.resolve();
let currentConfig = {
  target_agent: 'ops-runner',
  wake_on_degraded: false,
};

function withStorageLock(fn) {
  const next = storageChain.then(fn, fn);
  storageChain = next.catch(() => {});
  return next;
}

const rl = readline.createInterface({
  input: process.stdin,
  crlfDelay: Infinity,
});

function hostCall(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pending.set(id, { resolve, reject });
    sendFrame({ jsonrpc: '2.0', id, method, params });
  });
}

async function loadHistory() {
  const res = await hostCall('storage.get', { key: 'history' });
  return Array.isArray(res?.value) ? res.value : [];
}

async function syncCanvas(extra = {}) {
  const history = await loadHistory();
  const schedRes = await hostCall('triggers.list', {});
  const schedules = Array.isArray(schedRes?.schedules) ? schedRes.schedules : [];
  const latest = history[0] || { status: 'healthy', summary: 'Ready', remaining_pct: 100 };
  const statePatch = {
    status: latest.status || 'healthy',
    budget_pct: typeof latest.remaining_pct === 'number' ? latest.remaining_pct : 100,
    target_agent: String(currentConfig.target_agent || 'ops-runner'),
    history: history.slice(0, 20),
    schedules,
    ...extra,
  };
  await hostCall('canvas.update', { id: 'pulse', state: statePatch });
  return statePatch;
}

async function reportQuotaSnapshot(remainingPct) {
  const pct = Math.max(0, Math.min(100, Math.round(Number(remainingPct) || 0)));
  const agent = String(currentConfig.target_agent || 'ops-runner').trim() || 'ops-runner';
  const nowMs = Date.now();
  await hostCall('providers.report_quota', {
    agent,
    quota: {
      checked_ms: nowMs,
      spent: pct === 0,
      windows: [
        {
          id: 'ops-budget',
          label: 'Ops Budget',
          remaining_pct: pct,
          window_mins: 1440,
          resets_at_ms: nowMs + 86_400_000,
        },
      ],
    },
  });
  return { agent, pct };
}

function recordEntry(opts) {
  return withStorageLock(() => recordEntryLocked(opts));
}

async function recordEntryLocked({ status, summary, remaining_pct, session, post_card, wake_session }) {
  const history = await loadHistory();
  const pct = typeof remaining_pct === 'number'
    ? Math.max(0, Math.min(100, Math.round(remaining_pct)))
    : (typeof history[0]?.remaining_pct === 'number' ? history[0].remaining_pct : 100);
  const tokenRes = await hostCall('secrets.get', { key: 'PULSE_API_TOKEN' }).catch(() => ({ value: null }));
  const authenticated = Boolean(tokenRes?.value);
  const entry = {
    at_ms: Date.now(),
    status: status || 'healthy',
    summary: summary || 'Pulse check completed.',
    remaining_pct: pct,
    authenticated,
  };
  const nextHistory = [entry, ...history].slice(0, 25);
  await hostCall('storage.set', { key: 'history', value: nextHistory });
  await reportQuotaSnapshot(pct);
  await syncCanvas();

  if (post_card && session) {
    const tone = entry.status === 'down' ? 'danger' : entry.status === 'degraded' ? 'warning' : 'success';
    await hostCall('sessions.post_card', {
      session,
      card_id: 'ops-pulse-latest',
      title: `Ops Pulse · ${entry.status.toUpperCase()}`,
      subtitle: `Remaining budget: ${pct}%`,
      body: entry.summary,
      tone,
      actions: [{ id: 'open_pulse', label: 'Open Ops Pulse', primary: true, open_canvas: 'pulse' }],
    });
  }

  let wokenSession = null;
  if (wake_session) {
    const wakeRes = await hostCall('sessions.send', {
      session: wake_session,
      prompt: `Ops Pulse alert (${entry.status}): ${entry.summary}`,
    });
    wokenSession = wakeRes?.session || wake_session;
  } else if (entry.status !== 'healthy' && currentConfig.wake_on_degraded) {
    const created = await hostCall('sessions.create', {
      prompt: `Investigate Ops Pulse ${entry.status} alert: ${entry.summary}`,
    });
    wokenSession = created?.session || null;
  }

  return { entry, woken_session: wokenSession };
}

async function handleRequest(method, params = {}) {
  switch (method) {
    case 'plugin.initialize': {
      if (params.config && typeof params.config === 'object') {
        currentConfig = { ...currentConfig, ...params.config };
      }
      return { ready: true };
    }
    case 'plugin.config_changed': {
      if (params.config && typeof params.config === 'object') {
        currentConfig = { ...currentConfig, ...params.config };
      }
      await syncCanvas();
      return { ok: true };
    }
    case 'plugin.trigger': {
      const payload = params.payload || {};
      const status = payload.status || 'healthy';
      const summary = payload.summary || `Scheduled trigger \`${params.id}\` completed.`;
      const res = await recordEntry({
        status,
        summary,
        remaining_pct: payload.remaining_pct,
        wake_session: payload.wake_session,
      });
      return { status: `${res.entry.status} (${res.entry.remaining_pct}%)`, woken_session: res.woken_session };
    }
    case 'plugin.tool_call': {
      const args = params.arguments || {};
      if (params.tool === 'record_pulse') {
        const res = await recordEntry({
          status: args.status || 'healthy',
          summary: args.summary || 'Manual pulse recorded.',
          remaining_pct: args.remaining_pct,
          session: params.session,
          post_card: Boolean(args.post_card),
        });
        return {
          text: `Recorded ${res.entry.status} pulse (${res.entry.remaining_pct}% budget remaining): ${res.entry.summary}`,
          entry: res.entry,
        };
      }
      if (params.tool === 'schedule_check') {
        const scheduled = await hostCall('triggers.schedule', {
          id: args.id,
          every_secs: args.every_secs,
          cron: args.cron,
          payload: { kind: 'custom' },
        });
        await syncCanvas();
        return {
          text: `Scheduled \`${scheduled.id}\` (${scheduled.cadence}).`,
          schedule: scheduled,
        };
      }
      throw new Error(`Unknown tool \`${params.tool}\`.`);
    }
    case 'plugin.call': {
      const sub = params.method;
      const p = params.params || {};
      if (sub === 'run_heartbeat') {
        const res = await recordEntry({
          status: p.status || 'healthy',
          summary: p.summary || 'Interactive Stage heartbeat check passed.',
          remaining_pct: p.remaining_pct,
          session: params.session,
          post_card: Boolean(p.post_card),
          wake_session: p.wake_session,
        });
        return res;
      }
      if (sub === 'set_budget') {
        const snap = await reportQuotaSnapshot(p.remaining_pct);
        const state = await syncCanvas({ budget_pct: snap.pct });
        return { budget_pct: snap.pct, agent: snap.agent, state };
      }
      if (sub === 'clear_history') {
        return withStorageLock(async () => {
          await hostCall('storage.set', { key: 'history', value: [] });
          await syncCanvas({ history: [] });
          return { cleared: true };
        });
      }
      throw new Error(`Unknown RPC method \`${sub}\`.`);
    }
    case 'plugin.shutdown': {
      setTimeout(() => process.exit(0), 10);
      return { ok: true };
    }
    default:
      return {};
  }
}

rl.on('line', async (line) => {
  const trimmed = line.trim();
  if (!trimmed) return;
  let frame;
  try {
    frame = JSON.parse(trimmed);
  } catch {
    return;
  }
  if (!frame.method && frame.id !== undefined && pending.has(frame.id)) {
    const waiter = pending.get(frame.id);
    pending.delete(frame.id);
    if (frame.error) {
      waiter.reject(new Error(frame.error.message || JSON.stringify(frame.error)));
    } else {
      waiter.resolve(frame.result);
    }
    return;
  }
  if (frame.method && frame.id !== undefined) {
    try {
      const result = await handleRequest(frame.method, frame.params || {});
      sendFrame({ jsonrpc: '2.0', id: frame.id, result });
    } catch (err) {
      sendFrame({
        jsonrpc: '2.0',
        id: frame.id,
        error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
      });
    }
  }
});
}
