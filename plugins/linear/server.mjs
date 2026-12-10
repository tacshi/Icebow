import { createInterface } from 'node:readline';

let nextRpcId = 1;
const pendingHostCalls = new Map();
let cachedConfig = { team_key: 'ENG', include_comments: true };
let storageChain = Promise.resolve();

function withStorageLock(fn) {
  const next = storageChain.then(fn, fn);
  storageChain = next.catch(() => {});
  return next;
}

function isLiveLinearKey(apiKey) {
  return Boolean(
    apiKey &&
      apiKey.startsWith('lin_api_') &&
      !apiKey.startsWith('lin_api_local_') &&
      !apiKey.startsWith('lin_api_test_'),
  );
}

const SEEDED_ISSUES = [
  {
    id: 'ENG-412',
    title: 'Prevent duplicate CI notifications when PR Watch auto-wakes',
    state: 'In Progress',
    priority: 'High',
    url: 'https://linear.app/alton/issue/ENG-412',
    description:
      'Hold Done notices briefly when a session has an active PR so immediate conflict auto-wakes cancel redundant push notifications.',
    comments: ['Reproduced on iOS pairing test.', 'Hold timer should be 10s (`DONE_HOLD`).'],
  },
  {
    id: 'ENG-418',
    title: 'Isolate plugin secrets from Seatbelt filesystem reads',
    state: 'Todo',
    priority: 'Urgent',
    url: 'https://linear.app/alton/issue/ENG-418',
    description:
      'Ensure `<ALTON_HOME>/plugins/secrets` is denied in SBPL and Bubblewrap so subprocesses must request secrets through capability-gated `secrets.get`.',
    comments: ['Verify `permissions.secrets` allowlist per key.'],
  },
  {
    id: 'ENG-425',
    title: 'Render @linear: mentions as native inline chips across desktop and mobile',
    state: 'Todo',
    priority: 'Medium',
    url: 'https://linear.app/alton/issue/ENG-425',
    description:
      'Serialize external mentions as `[@linear:ID](plugin://linear/ID)` so ProseMirror and conversation history share the same chip atom.',
    comments: [],
  },
];

function hostCall(method, params) {
  return new Promise((resolve, reject) => {
    const id = nextRpcId++;
    pendingHostCalls.set(id, { resolve, reject });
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
    // Keep defaults.
  }
  return cachedConfig;
}

async function readApiKey() {
  try {
    const res = await hostCall('secrets.get', { key: 'LINEAR_API_KEY' });
    return typeof res?.value === 'string' && res.value.trim() ? res.value.trim() : null;
  } catch {
    return null;
  }
}

async function loadLocalIssues() {
  const res = await hostCall('storage.get', { key: 'issues' });
  if (Array.isArray(res?.value) && res.value.length > 0) {
    return res.value;
  }
  await hostCall('storage.set', { key: 'issues', value: SEEDED_ISSUES });
  return SEEDED_ISSUES;
}

async function saveLocalIssues(issues, mode = 'local') {
  await hostCall('storage.set', { key: 'issues', value: issues });
  const cfg = await refreshConfig();
  await hostCall('canvas.update', {
    id: 'board',
    state: {
      issues,
      mode,
      team_key: String(cfg.team_key || 'ENG'),
    },
  });
  return issues;
}

async function fetchLiveLinearIssues(apiKey, queryText) {
  const gql = {
    query: `query Issues($filter: IssueFilter) {
      issues(first: 15, filter: $filter) {
        nodes {
          identifier
          title
          description
          url
          priorityLabel
          state { name }
          comments(first: 3) { nodes { body } }
        }
      }
    }`,
    variables: queryText
      ? { filter: { title: { containsIgnoreCase: queryText } } }
      : {},
  };
  const resp = await fetch('https://api.linear.app/graphql', {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      authorization: apiKey,
    },
    body: JSON.stringify(gql),
    signal: AbortSignal.timeout(8000),
  });
  if (!resp.ok) throw new Error(`Linear API HTTP ${resp.status}`);
  const body = await resp.json();
  const nodes = body?.data?.issues?.nodes;
  if (!Array.isArray(nodes)) throw new Error('Malformed Linear GraphQL response');
  return nodes.map((n) => ({
    id: n.identifier,
    title: n.title,
    state: n.state?.name || 'Todo',
    priority: n.priorityLabel || 'Medium',
    url: n.url || '',
    description: n.description || '',
    comments: Array.isArray(n.comments?.nodes) ? n.comments.nodes.map((c) => c.body) : [],
  }));
}

async function listIssues(queryText = '') {
  const apiKey = await readApiKey();
  let issues;
  let mode = 'local';
  if (isLiveLinearKey(apiKey)) {
    try {
      issues = await fetchLiveLinearIssues(apiKey, queryText);
      mode = 'linear_api';
    } catch {
      issues = await loadLocalIssues();
      mode = 'configured_fallback';
    }
  } else {
    issues = await loadLocalIssues();
    if (apiKey) mode = 'configured';
  }
  const q = String(queryText || '').trim().toLowerCase();
  const filtered = q
    ? issues.filter(
        (i) =>
          i.id.toLowerCase().includes(q) ||
          i.title.toLowerCase().includes(q) ||
          String(i.state || '').toLowerCase().includes(q),
      )
    : issues;
  await hostCall('canvas.update', {
    id: 'board',
    state: { issues, mode, team_key: String(cachedConfig.team_key || 'ENG') },
  });
  return { issues: filtered, mode };
}

function toneForIssue(issue) {
  if (issue.state === 'Done') return 'success';
  if (issue.priority === 'Urgent') return 'danger';
  if (issue.priority === 'High') return 'warning';
  return 'info';
}

async function postCardForIssue(session, issue) {
  if (!session) throw new Error('A session id is required to post an issue card.');
  const actions = [];
  if (issue.state !== 'In Progress') {
    actions.push({ id: 'state:In Progress', label: 'Start work', primary: true });
  }
  if (issue.state !== 'Done') {
    actions.push({ id: 'state:Done', label: 'Mark Done', primary: issue.state === 'In Progress' });
  }
  actions.push({ id: 'open_board', label: 'Open Board', primary: false, open_canvas: 'board' });

  await hostCall('sessions.post_card', {
    session,
    card_id: `linear-${issue.id}`,
    title: `${issue.id} · ${issue.title}`,
    subtitle: `${issue.state} · ${issue.priority}`,
    body: issue.description || '',
    tone: toneForIssue(issue),
    actions: actions.slice(0, 3),
  });
  await hostCall('sessions.link_item', {
    session,
    id: issue.id,
    kind_label: 'Linear',
    title: `${issue.id} · ${issue.title}`,
    url: issue.url || '',
    canvas: 'board',
  });
}

async function dispatch(method, args, session) {
  await refreshConfig();
  if (method === 'list' || method === 'search_issues') {
    return listIssues(args?.query || '');
  }
  if (method === 'create_issue') {
    const title = String(args?.title || '').trim();
    if (!title) throw new Error('Issue title is required.');
    return withStorageLock(async () => {
      const issues = await loadLocalIssues();
      const team =
        String(cachedConfig.team_key || 'ENG')
          .trim()
          .toUpperCase()
          .replace(/[^A-Z0-9]/g, '') || 'ENG';
      const nextNum = 430 + issues.length;
      const created = {
        id: `${team}-${nextNum}`,
        title,
        state: 'Todo',
        priority: String(args?.priority || 'Medium'),
        url: `https://linear.app/alton/issue/${team}-${nextNum}`,
        description: String(args?.description || '').trim(),
        comments: [],
      };
      issues.unshift(created);
      const apiKey = await readApiKey();
      await saveLocalIssues(issues, apiKey ? 'configured' : 'local');
      return { issue: created, count: issues.length };
    });
  }
  if (method === 'set_state') {
    const id = String(args?.id || '').trim().toUpperCase();
    const state = String(args?.state || 'Todo').trim();
    return withStorageLock(async () => {
      const issues = await loadLocalIssues();
      let found = issues.find((i) => i.id.toUpperCase() === id);
      if (!found) {
        const live = await listIssues('');
        found = live.issues.find((i) => i.id.toUpperCase() === id);
        if (found) {
          found = { ...found, state };
          issues.unshift(found);
          const apiKey = await readApiKey();
          await saveLocalIssues(issues, apiKey ? 'configured' : 'local');
          return { issue: found };
        }
        throw new Error(`Issue ${id} not found.`);
      }
      found.state = state;
      const apiKey = await readApiKey();
      await saveLocalIssues(issues, apiKey ? 'configured' : 'local');
      return { issue: found };
    });
  }
  if (method === 'post_issue_card') {
    const wanted = String(args?.id || '').trim().toUpperCase();
    const { issues } = await listIssues('');
    let found = issues.find((i) => i.id.toUpperCase() === wanted);
    if (!found) {
      const localIssues = await loadLocalIssues();
      found = localIssues.find((i) => i.id.toUpperCase() === wanted);
    }
    if (!found) throw new Error(`Issue ${wanted} not found.`);
    await postCardForIssue(session, found);
    return { posted: found.id };
  }
  throw new Error(`Unknown linear method: ${method}`);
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
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ protocol: 'alton-plugin/1' });
    } else if (frame.method === 'plugin.config_changed') {
      if (frame.params?.config) cachedConfig = { ...cachedConfig, ...frame.params.config };
      reply({ ok: true });
    } else if (frame.method === 'plugin.call') {
      reply(await dispatch(frame.params?.method, frame.params?.params, frame.params?.session));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await dispatch(frame.params?.tool, frame.params?.arguments, frame.params?.session));
    } else if (frame.method === 'plugin.source_query') {
      const { issues } = await listIssues(frame.params?.query || '');
      reply({
        items: issues.map((i) => ({
          id: i.id,
          title: i.title,
          subtitle: `${i.state} · ${i.priority}`,
          url: i.url || '',
        })),
      });
    } else if (frame.method === 'plugin.source_resolve') {
      await refreshConfig();
      const wanted = String(frame.params?.id || '').trim().toUpperCase();
      const { issues } = await listIssues('');
      const found = issues.find((i) => i.id.toUpperCase() === wanted);
      if (!found) {
        reply({});
        return;
      }
      const lines = [
        `Linear Issue ${found.id}: ${found.title}`,
        `State: ${found.state} | Priority: ${found.priority}`,
      ];
      if (found.description) lines.push(`Description: ${found.description}`);
      if (cachedConfig.include_comments && Array.isArray(found.comments) && found.comments.length > 0) {
        lines.push(`Recent comments:\n- ${found.comments.join('\n- ')}`);
      }
      reply({
        title: `${found.id} · ${found.title}`,
        kind_label: 'Linear',
        url: found.url || '',
        canvas: 'board',
        context: lines.join('\n'),
      });
    } else if (frame.method === 'plugin.command') {
      const args = String(frame.params?.args || '').trim();
      const session = frame.params?.session;
      const { issues } = await listIssues('');
      const target =
        issues.find((i) => args && i.id.toUpperCase() === args.toUpperCase()) || issues[0];
      if (target && session) {
        await postCardForIssue(session, target);
      }
      const prompt = target
        ? `Triage Linear issue ${target.id} ("${target.title}"):\n${target.description}\n\nPropose a root-cause fix and verification plan.`
        : `Triage open Linear issues: ${args}`;
      reply({ prompt });
    } else if (frame.method === 'plugin.card_action') {
      const session = frame.params?.session;
      const cardId = String(frame.params?.card_id || '');
      const actionId = String(frame.params?.action_id || '');
      const issueId = cardId.replace(/^linear-/, '');
      if (actionId.startsWith('state:')) {
        const nextState = actionId.slice('state:'.length);
        const { issue } = await dispatch('set_state', { id: issueId, state: nextState }, session);
        if (session && issue) {
          await postCardForIssue(session, issue);
        }
        reply({ updated: issue?.id, state: issue?.state });
      } else {
        reply({ ok: true });
      }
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
