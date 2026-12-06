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

function assertReadOnlySql(sql) {
  const trimmed = String(sql || '').trim();
  if (!trimmed) throw new Error('SQL query cannot be empty.');
  const head = trimmed.split(/\s+/, 1)[0].toUpperCase();
  if (!['SELECT', 'WITH', 'PRAGMA', 'EXPLAIN'].includes(head)) {
    throw new Error('Only read-only SELECT, WITH, PRAGMA, and EXPLAIN queries are permitted.');
  }
  return trimmed;
}

function listTables(dbPath) {
  const db = new DatabaseSync(String(dbPath), { open: true, readOnly: true });
  try {
    const stmt = db.prepare(
      "SELECT name, type FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name ASC",
    );
    return stmt.all();
  } finally {
    db.close();
  }
}

function runQuery(dbPath, rawSql) {
  const sql = assertReadOnlySql(rawSql);
  const db = new DatabaseSync(String(dbPath), { open: true, readOnly: true });
  try {
    const stmt = db.prepare(sql);
    const rows = stmt.all().slice(0, MAX_ROWS);
    const columns = rows.length > 0 ? Object.keys(rows[0]) : [];
    return { columns, rows, count: rows.length };
  } finally {
    db.close();
  }
}

async function dispatch(method, args) {
  if (method === 'tables') {
    const tables = listTables(args?.db);
    await hostCall('canvas.update', {
      id: 'inspector',
      state: { db: String(args.db), tables },
    });
    return { tables };
  }
  if (method === 'query') {
    const tables = listTables(args?.db);
    const result = runQuery(args?.db, args?.sql);
    await hostCall('canvas.update', {
      id: 'inspector',
      state: {
        db: String(args.db),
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
  }
});
