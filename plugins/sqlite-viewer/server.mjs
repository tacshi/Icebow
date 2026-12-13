import fs from 'node:fs';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { DatabaseSync } from 'node:sqlite';

let nextRpcId = 1;
const pendingHostCalls = new Map();
const MAX_ROWS = 200;

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
  });
}

function allowedDatabaseRoots() {
  const roots = [];
  try {
    const parsed = JSON.parse(process.env.ALTON_WORKSPACE_ROOTS || '[]');
    if (Array.isArray(parsed)) {
      for (const item of parsed) {
        if (typeof item === 'string' && item.trim()) roots.push(item.trim());
      }
    }
  } catch {
    // Ignore malformed env.
  }
  if (process.env.ALTON_PLUGIN_DATA_DIR) {
    roots.push(process.env.ALTON_PLUGIN_DATA_DIR);
  }
  return roots
    .map((r) => {
      try {
        return fs.realpathSync(r);
      } catch {
        return null;
      }
    })
    .filter(Boolean);
}

function resolveWorkspaceDbPath(rawPath) {
  const input = String(rawPath || '').trim();
  if (!input) {
    throw new Error('Database path `db` is required.');
  }
  let resolved;
  try {
    resolved = fs.realpathSync(input);
  } catch {
    throw new Error(`SQLite file does not exist: ${input}`);
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    throw new Error(`Database path is not a regular file: ${resolved}`);
  }
  const roots = allowedDatabaseRoots();
  const allowed = roots.some((root) => resolved === root || resolved.startsWith(root + path.sep));
  if (!allowed) {
    throw new Error('Database path must reside inside an active workspace folder.');
  }
  return resolved;
}

function stripLeadingSqlComments(raw) {
  let s = String(raw || '');
  while (true) {
    s = s.trimStart();
    if (s.startsWith('--')) {
      const nl = s.indexOf('\n');
      s = nl === -1 ? '' : s.slice(nl + 1);
      continue;
    }
    if (s.startsWith('/*')) {
      const end = s.indexOf('*/', 2);
      if (end === -1) return '';
      s = s.slice(end + 2);
      continue;
    }
    break;
  }
  return s;
}

function assertReadOnlySql(sql) {
  const trimmed = String(sql || '').trim();
  const uncommented = stripLeadingSqlComments(trimmed);
  if (!uncommented) throw new Error('SQL query cannot be empty.');
  const head = uncommented.split(/\s+/, 1)[0].toUpperCase();
  if (!['SELECT', 'WITH', 'PRAGMA', 'EXPLAIN'].includes(head)) {
    throw new Error('Only read-only SELECT, WITH, PRAGMA, and EXPLAIN queries are permitted.');
  }
  return trimmed;
}

function normalizeSqlValue(val) {
  if (typeof val === 'bigint') return val.toString();
  if (val instanceof Uint8Array) return `<BLOB ${val.byteLength} bytes>`;
  return val;
}

function normalizeRow(row) {
  if (!row || typeof row !== 'object') return row;
  const out = {};
  for (const [k, v] of Object.entries(row)) {
    out[k] = normalizeSqlValue(v);
  }
  return out;
}

function listTables(dbPath) {
  const safePath = resolveWorkspaceDbPath(dbPath);
  const db = new DatabaseSync(safePath, { open: true, readOnly: true });
  try {
    db.exec('PRAGMA query_only = ON');
    const stmt = db.prepare(
      "SELECT name, type FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name ASC",
    );
    return { safePath, tables: stmt.all().map(normalizeRow) };
  } finally {
    db.close();
  }
}

function runQuery(safePath, rawSql) {
  const sql = assertReadOnlySql(rawSql);
  const db = new DatabaseSync(safePath, { open: true, readOnly: true });
  try {
    db.exec('PRAGMA query_only = ON');
    const stmt = db.prepare(sql);
    if (typeof stmt.setReadBigInts === 'function') {
      stmt.setReadBigInts(true);
    }
    const rows = [];
    for (const row of stmt.iterate()) {
      rows.push(normalizeRow(row));
      if (rows.length >= MAX_ROWS) break;
    }
    let columns = [];
    if (typeof stmt.columns === 'function') {
      columns = stmt.columns().map((c) => c.name);
    }
    if (columns.length === 0 && rows.length > 0) {
      columns = Object.keys(rows[0]);
    }
    return { columns, rows, count: rows.length };
  } finally {
    db.close();
  }
}

async function dispatch(method, args) {
  if (method === 'tables') {
    const { safePath, tables } = listTables(args?.db);
    await hostCall('canvas.update', {
      id: 'inspector',
      state: { db: safePath, tables },
    });
    return { tables };
  }
  if (method === 'query') {
    const { safePath, tables } = listTables(args?.db);
    const result = runQuery(safePath, args?.sql);
    await hostCall('canvas.update', {
      id: 'inspector',
      state: {
        db: safePath,
        sql: String(args.sql),
        tables,
        columns: result.columns,
        rows: result.rows,
      },
    });
    return result;
  }
  throw new Error(`Unknown sqlite-viewer method: ${method}`);
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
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

rl.on('line', async (line) => {
  if (!line.trim()) return;
  let frame;
  try {
    frame = JSON.parse(line);
  } catch {
    return;
  }

  if (!frame.method && frame.id != null && pendingHostCalls.has(frame.id)) {
    const pending = pendingHostCalls.get(frame.id);
    pendingHostCalls.delete(frame.id);
    if (frame.error) pending.reject(new Error(frame.error.message || 'Host RPC error'));
    else pending.resolve(frame.result);
    return;
  }

  inFlight += 1;
  const reply = (result) => {
    process.stdout.write(JSON.stringify({ jsonrpc: '2.0', id: frame.id, result }) + '\n');
  };
  const fail = (err) => {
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
      reply({ protocol: 'alton-plugin/1' });
    } else if (frame.method === 'plugin.call') {
      reply(await dispatch(frame.params?.method, frame.params?.params));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await dispatch(frame.params?.tool, frame.params?.arguments));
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
    maybeExitOnEof();
  }
});
