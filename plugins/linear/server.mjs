import { createInterface } from 'node:readline';

const LINEAR_API_URL = process.env.LINEAR_API_URL || 'https://api.linear.app/graphql';
const NOT_CONNECTED_MSG = 'Linear is not connected. Connect your Linear account in Settings → Connectors.';
const NO_WRITE_MSG =
  'Your Linear connection can only read. Reconnect Linear in Settings → Connectors and allow creating and updating issues.';

let nextRpcId = 1;
const pendingHostCalls = new Map();
let cachedConfig = { team_key: '', include_comments: true };

const ISSUE_FIELDS = `
  id
  identifier
  title
  description
  url
  priority
  priorityLabel
  state { id name type }
  team { id key name }
  comments(first: 5) {
    nodes {
      body
      user { name }
    }
  }
`;

const PRIORITY_TO_NUMBER = {
  urgent: 1,
  high: 2,
  medium: 3,
  normal: 3,
  low: 4,
};

const STATE_NAME_TO_TYPE = {
  backlog: 'backlog',
  todo: 'unstarted',
  'to do': 'unstarted',
  unstarted: 'unstarted',
  'in progress': 'started',
  started: 'started',
  done: 'completed',
  completed: 'completed',
  canceled: 'canceled',
  cancelled: 'canceled',
};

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
    // Keep defaults.
  }
  return cachedConfig;
}

function normalizedTeamKey(override) {
  return String(override ?? cachedConfig.team_key ?? '')
    .trim()
    .toUpperCase();
}

/**
 * The `Authorization` header for the Linear connector: OAuth tokens go as `Bearer <token>`, and a
 * personal API key goes bare, as Linear asks.
 */
function authorizationOf(res) {
  const token = typeof res?.access_token === 'string' ? res.access_token.trim() : '';
  if (!token) return null;
  return res.credential === 'api_key' ? token : `Bearer ${token}`;
}

/** The Linear connector's `Authorization` header, or null when no Linear account is connected. */
async function readAuth() {
  try {
    return authorizationOf(await hostCall('auth.get_token', { auth_id: 'linear', scopes: ['read'] }));
  } catch {
    return null;
  }
}

/** The `Authorization` header for `scope`, or an error that says how to fix the connection. */
async function requireAuth(scope = 'read') {
  try {
    const auth = authorizationOf(await hostCall('auth.get_token', { auth_id: 'linear', scopes: [scope] }));
    if (auth) return auth;
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (scope === 'write' && msg.includes('not granted')) throw new Error(NO_WRITE_MSG);
    if (msg !== NOT_CONNECTED_MSG && !msg.includes('No connected ')) {
      throw err instanceof Error ? err : new Error(msg);
    }
  }
  throw new Error(NOT_CONNECTED_MSG);
}

function normalizeIssue(n) {
  return {
    id: n.identifier,
    uuid: n.id,
    title: n.title || '',
    state: n.state?.name || 'Todo',
    state_type: n.state?.type || '',
    priority: n.priorityLabel || 'No priority',
    url: n.url || '',
    description: n.description || '',
    team_id: n.team?.id || '',
    team_key: n.team?.key || '',
    comments: Array.isArray(n.comments?.nodes)
      ? n.comments.nodes
          .map((c) => {
            const body = String(c?.body || '').trim();
            if (!body) return '';
            const author = String(c?.user?.name || '').trim();
            return author ? `${author}: ${body}` : body;
          })
          .filter(Boolean)
      : [],
  };
}

async function linearGraphQL(auth, query, variables = {}) {
  const resp = await fetch(LINEAR_API_URL, {
    method: 'POST',
    headers: {
      'content-type': 'application/json',
      authorization: auth,
    },
    body: JSON.stringify({ query, variables }),
    signal: AbortSignal.timeout(10000),
  });
  let body = null;
  try {
    body = await resp.json();
  } catch {
    // Handled below via status check.
  }
  if (!resp.ok) {
    const detail = body?.errors?.[0]?.message || body?.message || '';
    throw new Error(detail ? `Linear API HTTP ${resp.status}: ${detail}` : `Linear API HTTP ${resp.status}`);
  }
  if (Array.isArray(body?.errors) && body.errors.length > 0) {
    const msg = body.errors.map((e) => e?.message || 'GraphQL error').join('; ');
    throw new Error(`Linear API error: ${msg}`);
  }
  if (!body || typeof body.data !== 'object' || body.data === null) {
    throw new Error('Malformed Linear GraphQL response.');
  }
  return body.data;
}

async function syncBoard(state) {
  try {
    await hostCall('canvas.update', { id: 'board', state });
  } catch {
    // Host canvas may be closed.
  }
}

function isIssueIdentifier(raw) {
  return /^[A-Z][A-Z0-9]*-\d+$/i.test(String(raw || '').trim());
}

async function fetchIssueById(auth, idOrKey) {
  const clean = String(idOrKey || '').trim();
  if (!clean) return null;
  try {
    const data = await linearGraphQL(
      auth,
      `query IssueById($id: String!) {
        issue(id: $id) {
          ${ISSUE_FIELDS}
        }
      }`,
      { id: clean },
    );
    return data.issue ? normalizeIssue(data.issue) : null;
  } catch (err) {
    const msg = String(err?.message || '').toLowerCase();
    if (msg.includes('entity not found') || msg.includes('not found')) {
      return null;
    }
    throw err;
  }
}

async function fetchIssues(auth, queryText = '') {
  const q = String(queryText || '').trim();
  const teamKey = normalizedTeamKey();

  if (isIssueIdentifier(q)) {
    try {
      const exact = await fetchIssueById(auth, q.toUpperCase());
      if (exact) return [exact];
    } catch {
      // Fall through to filtered list query if exact lookup fails.
    }
  }

  const filter = {};
  if (teamKey) {
    filter.team = { key: { eq: teamKey } };
  }
  if (q) {
    const or = [
      { title: { containsIgnoreCase: q } },
      { description: { containsIgnoreCase: q } },
    ];
    if (/^\d+$/.test(q)) {
      or.push({ number: { eq: Number(q) } });
    }
    filter.or = or;
  }

  const hasFilter = Object.keys(filter).length > 0;
  const data = await linearGraphQL(
    auth,
    `query ListIssues($filter: IssueFilter) {
      issues(first: 25, filter: $filter, orderBy: updatedAt) {
        nodes {
          ${ISSUE_FIELDS}
        }
      }
    }`,
    hasFilter ? { filter } : {},
  );
  const nodes = data?.issues?.nodes;
  if (!Array.isArray(nodes)) {
    throw new Error('Malformed Linear issues response.');
  }
  return nodes.map(normalizeIssue);
}

async function listIssues(queryText = '', { strict = false, updateBoard = true } = {}) {
  await refreshConfig();
  const q = String(queryText || '').trim();
  const shouldSyncBoard = updateBoard && q === '';
  const teamKey = normalizedTeamKey();
  const auth = strict ? await requireAuth('read').catch((err) => {
    if (shouldSyncBoard) {
      const isUnconn = err?.message === NOT_CONNECTED_MSG;
      void syncBoard({ issues: [], mode: isUnconn ? 'unconfigured' : 'error', team_key: teamKey, error: err?.message || String(err) });
    }
    throw err;
  }) : await readAuth();
  if (!auth) {
    if (shouldSyncBoard) {
      await syncBoard({ issues: [], mode: 'unconfigured', team_key: teamKey, error: NOT_CONNECTED_MSG });
    }
    if (strict) throw new Error(NOT_CONNECTED_MSG);
    return { issues: [], mode: 'unconfigured', error: NOT_CONNECTED_MSG };
  }
  try {
    const issues = await fetchIssues(auth, q);
    if (shouldSyncBoard) {
      await syncBoard({ issues, mode: 'linear_api', team_key: teamKey, error: '' });
    }
    return { issues, mode: 'linear_api' };
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    if (shouldSyncBoard) {
      await syncBoard({ issues: [], mode: 'error', team_key: teamKey, error: msg });
    }
    throw err;
  }
}

async function resolveTeam(auth, preferredKey) {
  const data = await linearGraphQL(
    auth,
    `query ListTeams {
      teams(first: 50) {
        nodes { id key name }
      }
    }`,
  );
  const teams = Array.isArray(data?.teams?.nodes) ? data.teams.nodes : [];
  if (teams.length === 0) {
    throw new Error('No Linear teams found for this API key.');
  }
  const wanted = normalizedTeamKey(preferredKey);
  if (wanted) {
    const match = teams.find((t) => String(t.key || '').toUpperCase() === wanted);
    if (!match) {
      const available = teams.map((t) => t.key).filter(Boolean).join(', ');
      throw new Error(`Linear team \`${wanted}\` not found. Available teams: ${available || 'none'}.`);
    }
    return match;
  }
  return teams[0];
}

async function createIssue(args) {
  await refreshConfig();
  const title = String(args?.title || '').trim();
  if (!title) throw new Error('Issue title is required.');

  const auth = await requireAuth('write');
  const team = await resolveTeam(auth, args?.team_key);
  const input = { title, teamId: team.id };

  const description = String(args?.description || '').trim();
  if (description) input.description = description;

  const prioKey = String(args?.priority || '').trim().toLowerCase();
  if (prioKey && PRIORITY_TO_NUMBER[prioKey] !== undefined) {
    input.priority = PRIORITY_TO_NUMBER[prioKey];
  }

  const data = await linearGraphQL(
    auth,
    `mutation IssueCreate($input: IssueCreateInput!) {
      issueCreate(input: $input) {
        success
        issue {
          ${ISSUE_FIELDS}
        }
      }
    }`,
    { input },
  );
  if (!data?.issueCreate?.success || !data.issueCreate.issue) {
    throw new Error('Linear rejected issue creation.');
  }
  const created = normalizeIssue(data.issueCreate.issue);
  await listIssues('').catch(() => {});
  return {
    issue: created,
    text: `Created Linear issue ${created.id}: ${created.title}${created.url ? ` (${created.url})` : ''}`,
  };
}

async function resolveWorkflowState(auth, teamId, wantedName) {
  const data = await linearGraphQL(
    auth,
    `query TeamWorkflowStates($filter: WorkflowStateFilter) {
      workflowStates(filter: $filter) {
        nodes { id name type position }
      }
    }`,
    { filter: { team: { id: { eq: teamId } } } },
  );
  const states = Array.isArray(data?.workflowStates?.nodes) ? data.workflowStates.nodes : [];
  const lower = String(wantedName || '').trim().toLowerCase();
  const byName = states.find((s) => String(s.name || '').trim().toLowerCase() === lower);
  if (byName) return byName;

  const targetType = STATE_NAME_TO_TYPE[lower];
  if (targetType) {
    const byType = states
      .filter((s) => String(s.type || '').toLowerCase() === targetType)
      .sort((a, b) => (a.position ?? 0) - (b.position ?? 0))[0];
    if (byType) return byType;
  }

  const available = states.map((s) => s.name).filter(Boolean).join(', ');
  throw new Error(`Workflow state \`${wantedName}\` not found for team. Available states: ${available || 'none'}.`);
}

async function setIssueState(args) {
  await refreshConfig();
  const id = String(args?.id || '').trim();
  const nextStateName = String(args?.state || '').trim();
  if (!id) throw new Error('Issue id is required.');
  if (!nextStateName) throw new Error('Target state is required.');

  const auth = await requireAuth('write');
  const existing = await fetchIssueById(auth, id);
  if (!existing) throw new Error(`Linear issue ${id} not found.`);
  if (!existing.team_id) throw new Error(`Linear issue ${existing.id} is missing a team id.`);

  const targetState = await resolveWorkflowState(auth, existing.team_id, nextStateName);
  const data = await linearGraphQL(
    auth,
    `mutation IssueUpdate($id: String!, $input: IssueUpdateInput!) {
      issueUpdate(id: $id, input: $input) {
        success
        issue {
          ${ISSUE_FIELDS}
        }
      }
    }`,
    { id: existing.uuid || existing.id, input: { stateId: targetState.id } },
  );
  if (!data?.issueUpdate?.success || !data.issueUpdate.issue) {
    throw new Error(`Linear rejected state update for ${existing.id}.`);
  }
  const updated = normalizeIssue(data.issueUpdate.issue);
  await listIssues('').catch(() => {});
  return { issue: updated };
}

function toneForIssue(issue) {
  if (issue.state_type === 'completed' || issue.state.toLowerCase() === 'done') return 'success';
  if (issue.priority === 'Urgent') return 'danger';
  if (issue.priority === 'High') return 'warning';
  return 'info';
}

async function postCardForIssue(session, issue) {
  if (!session) throw new Error('A session id is required to post an issue card.');
  const actions = [];
  if (issue.state_type !== 'started' && issue.state.toLowerCase() !== 'in progress') {
    actions.push({ id: 'state:In Progress', label: 'Start work', primary: true });
  }
  if (issue.state_type !== 'completed' && issue.state.toLowerCase() !== 'done') {
    actions.push({
      id: 'state:Done',
      label: 'Mark Done',
      primary: issue.state_type === 'started' || issue.state.toLowerCase() === 'in progress',
    });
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
  if (method === 'list') {
    return listIssues(args?.query || '', { strict: false });
  }
  if (method === 'search_issues') {
    const { issues } = await listIssues(args?.query || '', { strict: true, updateBoard: false });
    if (issues.length === 0) {
      return { text: 'No matching Linear issues found.' };
    }
    const lines = issues.map((i) => {
      const urlPart = i.url ? ` — ${i.url}` : '';
      return `- ${i.id}: ${i.title} [${i.state} · ${i.priority}]${urlPart}`;
    });
    return { text: lines.join('\n') };
  }
  if (method === 'create_issue') {
    return createIssue(args || {});
  }
  if (method === 'set_state') {
    return setIssueState(args || {});
  }
  if (method === 'post_issue_card') {
    await refreshConfig();
    const wanted = String(args?.id || '').trim();
    if (!wanted) throw new Error('Issue identifier is required.');
    const auth = await requireAuth();
    const found = await fetchIssueById(auth, wanted);
    if (!found) throw new Error(`Linear issue ${wanted} not found.`);
    await postCardForIssue(session, found);
    return { posted: found.id };
  }
  throw new Error(`Unknown linear method: ${method}`);
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
let inFlight = 0;
let stdinClosed = false;

function rejectAllPendingHostCalls() {
  for (const [id, pending] of Array.from(pendingHostCalls.entries())) {
    pendingHostCalls.delete(id);
    pending.reject(new Error('Host stdin closed'));
  }
}

function maybeExitOnEof() {
  if (stdinClosed && inFlight === 0) {
    process.exit(0);
  }
}

rl.on('close', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
  maybeExitOnEof();
});
process.stdin.on('end', () => {
  stdinClosed = true;
  rejectAllPendingHostCalls();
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
      void listIssues('', { strict: false, updateBoard: true }).catch(() => {});
    } else if (frame.method === 'plugin.call') {
      reply(await dispatch(frame.params?.method, frame.params?.params, frame.params?.session));
    } else if (frame.method === 'plugin.tool_call') {
      reply(await dispatch(frame.params?.tool, frame.params?.arguments, frame.params?.session));
    } else if (frame.method === 'plugin.source_query') {
      const auth = await readAuth();
      if (!auth) {
        reply({ items: [] });
        return;
      }
      const { issues } = await listIssues(frame.params?.query || '', { strict: true, updateBoard: false });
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
      const auth = await readAuth();
      const wanted = String(frame.params?.id || '').trim();
      if (!auth || !wanted) {
        reply({});
        return;
      }
      const found = await fetchIssueById(auth, wanted);
      if (!found) {
        reply({});
        return;
      }
      const lines = [
        `Linear Issue ${found.id}: ${found.title}`,
        `State: ${found.state} | Priority: ${found.priority}`,
      ];
      if (found.url) lines.push(`URL: ${found.url}`);
      if (found.description) lines.push(`Description: ${found.description}`);
      if (cachedConfig.include_comments && Array.isArray(found.comments) && found.comments.length > 0) {
        lines.push(`Recent comments:\n- ${found.comments.join('\n- ')}`);
      }
      reply({
        prepend_context: lines.join('\n'),
        link: {
          title: `${found.id} · ${found.title}`,
          kind_label: 'Linear',
          url: found.url || '',
          canvas: 'board',
        },
      });
    } else if (frame.method === 'plugin.command') {
      await refreshConfig();
      const args = String(frame.params?.args || '').trim();
      const session = frame.params?.session;
      const auth = await requireAuth();
      let target = null;
      if (isIssueIdentifier(args)) {
        target = await fetchIssueById(auth, args.toUpperCase());
      }
      if (!target) {
        const { issues } = await listIssues(args, { strict: true, updateBoard: args === '' });
        target = issues[0] || null;
      }
      if (target && session) {
        await postCardForIssue(session, target);
      }
      const prompt = target
        ? `Triage Linear issue ${target.id} ("${target.title}"):\n${target.description || '(No description)'}\n\nPropose a root-cause fix and verification plan.`
        : `Triage open Linear issues${args ? `: ${args}` : ''}.`;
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
  } finally {
    inFlight -= 1;
    maybeExitOnEof();
  }
});
