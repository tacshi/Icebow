import { randomUUID } from 'node:crypto';
import { createInterface } from 'node:readline';

const pending = new Map();
const send = frame => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...frame }) + '\n');

function host(method, params = {}) {
  return new Promise((resolve, reject) => {
    const id = randomUUID();
    pending.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

function text(value) {
  if (typeof value !== 'string' || !value.trim() || value.length > 2000)
    throw Error('Enter 1–2000 characters.');
  return value.trim();
}

async function board() {
  const projects = await host('goals.list');
  const { entries } = await host('storage.list');
  return projects.map(p => ({
    ...p, goals: p.goals.map(g => ({ ...g, entries: entries['goal-' + g.id] ?? [] }))
  }));
}

async function dispatch(method, args, session) {
  const projects = await board();
  if (method === 'list') return projects;
  const { action, goal, target } = args;
  if (method === 'manage' && action === 'create') {
    await host('goals.edit', { project: args.project, id: 0, edit: { create: text(args.text) } });
    return board();
  }
  const owner = projects.find(p => p.goals.some(g => g.id === goal));
  if (!owner) throw Error('Refresh and choose a goal.');
  const current = owner.goals.find(g => g.id === goal);
  if (method === 'manage') {
    let edit;
    switch (action) {
      case 'rename': edit = { rename: text(args.text) }; break;
      case 'objective': edit = { objective: args.text === '' ? '' : text(args.text) }; break;
      case 'link': case 'unlink':
        if (!session) throw Error('Run this tool from the session to link.');
        edit = { session: [session, action === 'link'] }; break;
      case 'complete': case 'reopen': edit = { completed: action === 'complete' }; break;
      default: throw Error('Unknown goal action.');
    }
    await host('goals.edit', { project: owner.project, id: goal, edit });
  } else if (method === 'track') {
    const entries = current.entries;
    const entry = entries.find(e => e.id === args.entry);
    switch (action) {
      case 'criterion': case 'decision': case 'verification':
        entries.push({ id: randomUUID(), kind: action, text: text(args.text), session }); break;
      case 'dependency':
        if (target === goal || !owner.goals.some(g => g.id === target) || entries.some(e => e.target === target))
          throw Error('Choose a different goal in this project.');
        entries.push({ id: randomUUID(), kind: action, target }); break;
      case 'check': case 'uncheck':
        if (entry?.kind !== 'criterion') throw Error('Choose a criterion.');
        entry.met = action === 'check'; break;
      case 'remove':
        if (!entry) throw Error('Entry already removed.');
        entries.splice(entries.indexOf(entry), 1); break;
      default: throw Error('Unknown tracking action.');
    }
    await host('storage.set', { key: 'goal-' + goal, value: entries.length ? entries : null });
  } else throw Error('Unknown goal tool.');
  return board();
}

async function pruneDeletedGoal(goalId) {
  if (!Number.isInteger(goalId)) return { deleted: false };
  const deleted = await host('storage.delete', { key: 'goal-' + goalId });
  const { entries } = await host('storage.list');
  for (const [key, list] of Object.entries(entries || {})) {
    if (!key.startsWith('goal-') || !Array.isArray(list)) continue;
    const filtered = list.filter(e => !(e?.kind === 'dependency' && e.target === goalId));
    if (filtered.length !== list.length) {
      await host('storage.set', { key, value: filtered.length ? filtered : null });
    }
  }
  return { deleted: Boolean(deleted?.deleted) };
}

async function handle({ method, params = {} }) {
  if (method === 'plugin.initialize') return { ready: true };
  if (method === 'plugin.shutdown') return { ok: true };
  if (method === 'plugin.hook') {
    if (params.event === 'goal.deleted') {
      return pruneDeletedGoal(Number(params.payload?.goal));
    }
    return { ok: true };
  }
  if (method === 'plugin.call') return dispatch(params.method, params.params ?? {}, params.session);
  if (method === 'plugin.tool_call') {
    const result = await dispatch(params.tool, params.arguments ?? {}, params.session);
    return { text: JSON.stringify(result) };
  }
  throw Error('Unknown request.');
}

// Serialize edits but let host replies resolve while a request is in flight.
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
let queue = Promise.resolve();
let inFlight = 0;
let stdinClosed = false;

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    process.exit(0);
  }
}

rl.on('close', () => {
  stdinClosed = true;
  maybeExitOnEof();
});
process.stdin.on('end', () => {
  stdinClosed = true;
  maybeExitOnEof();
});

rl.on('line', line => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }
  const { id, result, error } = frame;
  if (!frame.method) {
    const call = pending.get(id);
    pending.delete(id);
    if (error) call?.reject(Error(error.message));
    else call?.resolve(result);
    return;
  }
  const shuttingDown = frame.method === 'plugin.shutdown';
  inFlight += 1;
  queue = queue.then(() => handle(frame)).then(
    res => send({ id, result: res }),
    err => send({ id, error: { code: -32000, message: err.message } })
  ).finally(() => {
    inFlight -= 1;
    if (shuttingDown) {
      rl.close();
      process.exit(0);
    }
    maybeExitOnEof();
  });
});
