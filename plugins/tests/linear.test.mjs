// Regression tests for plugins/linear/server.mjs:
// B16 (pagination of users, issueLabels, teams, projects) and preserving board state on transient auth error.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { createMockServer, createPluginHost } from './host.mjs';

const linearHost = createPluginHost('linear');

function paginateSlice(items, first, after) {
  const start = after ? Number(after) : 0;
  const nodes = items.slice(start, start + first);
  const next = start + nodes.length;
  return {
    nodes,
    pageInfo: {
      hasNextPage: next < items.length,
      endCursor: next < items.length ? String(next) : null,
    },
  };
}

test('B16: Linear paginates users, issueLabels, teams, and projects beyond the first page', async () => {
  const teams = Array.from({ length: 60 }, (_, i) => ({ id: `t-${i}`, key: `TM${i}`, name: `Team ${i}` }));
  const projects = Array.from({ length: 60 }, (_, i) => ({
    id: `p-${i}`,
    name: `Project ${i}`,
    description: '',
    state: 'started',
    url: `https://linear.test/p-${i}`,
    targetDate: '',
    startDate: '',
    progress: 0.5,
    updatedAt: '2026-01-01T00:00:00Z',
    teams: { nodes: [teams[55]] },
  }));
  const users = Array.from({ length: 60 }, (_, i) => ({
    id: `u-${i}`,
    name: `Person ${i}`,
    displayName: `Person ${i}`,
    email: `p${i}@example.com`,
    active: true,
  }));
  const labels = Array.from({ length: 260 }, (_, i) => ({
    id: `lbl-${i}`,
    name: `label-${i}`,
    color: '#999999',
    team: null,
  }));
  const createdInputs = [];
  let labelCreateCalls = 0;

  const mock = await createMockServer({
    onHttp: (_req, res, { bodyJson }) => {
      const q = String(bodyJson?.query || '');
      const vars = bodyJson?.variables || {};
      res.writeHead(200, { 'content-type': 'application/json' });
      if (q.includes('ListTeams')) {
        res.end(JSON.stringify({ data: { teams: paginateSlice(teams, 50, vars.after) } }));
        return;
      }
      if (q.includes('ListProjects')) {
        res.end(JSON.stringify({ data: { projects: paginateSlice(projects, 50, vars.after) } }));
        return;
      }
      if (q.includes('ListUsers')) {
        res.end(JSON.stringify({ data: { users: paginateSlice(users, 50, vars.after) } }));
        return;
      }
      if (q.includes('ListLabels')) {
        res.end(JSON.stringify({ data: { issueLabels: paginateSlice(labels, 250, vars.after) } }));
        return;
      }
      if (q.includes('IssueLabelCreate')) {
        labelCreateCalls += 1;
        res.end(JSON.stringify({ errors: [{ message: 'Duplicate label name' }] }));
        return;
      }
      if (q.includes('IssueCreate')) {
        createdInputs.push(vars.input);
        res.end(
          JSON.stringify({
            data: {
              issueCreate: {
                success: true,
                issue: {
                  id: 'uuid-1',
                  identifier: 'TM55-1',
                  number: 1,
                  title: vars.input.title,
                  description: '',
                  url: 'https://linear.test/TM55-1',
                  priority: 0,
                  priorityLabel: 'No priority',
                  createdAt: '2026-01-01T00:00:00Z',
                  updatedAt: '2026-01-01T00:00:00Z',
                  state: { id: 's1', name: 'Todo', type: 'unstarted', color: '#ccc', position: 0 },
                  team: teams[55],
                  assignee: users[55],
                  project: projects[55],
                  labels: { nodes: [labels[255]] },
                  parent: null,
                },
              },
            },
          }),
        );
        return;
      }
      res.end(JSON.stringify({ data: { issues: { nodes: [] }, workflowStates: { nodes: [] } } }));
    },
  });

  try {
    const plugin = linearHost({
      env: { LINEAR_API_URL: mock.httpUrl },
      answer: (method) => {
        if (method === 'auth.get_token') return { access_token: 'lin-tok', credential: 'api_key' };
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: {} });

    const created = await plugin.ask('tool_call', {
      tool: 'create_issue',
      arguments: {
        title: 'Paginated issue',
        team_key: 'TM55',
        project: 'Project 55',
        assignee: 'p55@example.com',
        labels: ['label-255'],
      },
    });
    assert.equal(labelCreateCalls, 0, 'existing label on page 2 must be found without creating a duplicate');
    assert.equal(createdInputs.length, 1);
    assert.equal(createdInputs[0].teamId, 't-55');
    assert.equal(createdInputs[0].projectId, 'p-55');
    assert.equal(createdInputs[0].assigneeId, 'u-55');
    assert.deepEqual(createdInputs[0].labelIds, ['lbl-255']);
    assert.match(created.text, /TM55-1/);
  } finally {
    await mock.close();
  }
});

test('Linear does not wipe board state on transient auth.get_token failure', async () => {
  const boardUpdates = [];
  let failAuth = false;

  const mock = await createMockServer({
    onHttp: (_req, res, { bodyJson }) => {
      const q = String(bodyJson?.query || '');
      res.writeHead(200, { 'content-type': 'application/json' });
      if (q.includes('ListIssues')) {
        res.end(
          JSON.stringify({
            data: {
              issues: {
                nodes: [
                  {
                    id: 'uuid-1',
                    identifier: 'ENG-1',
                    number: 1,
                    title: 'Keep me on board',
                    description: '',
                    url: 'https://linear.test/ENG-1',
                    priority: 2,
                    priorityLabel: 'High',
                    createdAt: '2026-01-01T00:00:00Z',
                    updatedAt: '2026-01-01T00:00:00Z',
                    state: { id: 's1', name: 'Todo', type: 'unstarted', color: '#ccc', position: 0 },
                    team: { id: 't1', key: 'ENG', name: 'Engineering' },
                    assignee: null,
                    project: null,
                    labels: { nodes: [] },
                    parent: null,
                  },
                ],
              },
            },
          }),
        );
        return;
      }
      res.end(
        JSON.stringify({
          data: {
            teams: { nodes: [{ id: 't1', key: 'ENG', name: 'Engineering' }] },
            projects: { nodes: [] },
            workflowStates: { nodes: [] },
          },
        }),
      );
    },
  });

  try {
    const plugin = linearHost({
      env: { LINEAR_API_URL: mock.httpUrl },
      answer: (method, params) => {
        if (method === 'auth.get_token') {
          if (failAuth) throw new Error('Token refresh timed out');
          return { access_token: 'lin-tok', credential: 'api_key' };
        }
        if (method === 'canvas.update') {
          boardUpdates.push(params.state);
          return { ok: true };
        }
        return undefined;
      },
    });
    await plugin.ask('initialize', { config: {} });

    const first = await plugin.ask('call', { method: 'board_data', params: {} });
    assert.equal(first.issues.length, 1);
    assert.equal(boardUpdates.at(-1).issues.length, 1);

    // Transient auth error during a team filter switch must preserve loaded issues AND prior team_key.
    failAuth = true;
    await plugin.ask('call', { method: 'board_data', params: { team_key: 'OPS' } }).catch(() => {});
    const latest = boardUpdates.at(-1);
    assert.equal(latest.issues.length, 1, 'board issues must be preserved across transient auth failure');
    assert.equal(latest.team_key, '', 'prior team_key must stay aligned with preserved board issues');
    assert.notEqual(latest.mode, 'unconfigured');
    assert.match(latest.error, /Token refresh timed out/);
  } finally {
    await mock.close();
  }
});
