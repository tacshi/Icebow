import { hostCall, isNotConnectedError, serve } from './sdk.mjs';

const API_ORIGIN = (process.env.AZURE_DEVOPS_API_URL || 'https://dev.azure.com').replace(/\/+$/, '');
const VSSPS_ORIGIN = (process.env.AZURE_DEVOPS_VSSPS_URL || 'https://app.vssps.visualstudio.com').replace(/\/+$/, '');
const API_VERSION = '7.1';
const REQUEST_TIMEOUT_MS = Math.max(50, Number(process.env.AZURE_DEVOPS_TIMEOUT_MS ?? 10000) || 10000);
const MAX_PR_PAGES = 10;
const NOT_CONNECTED_MSG =
  'Azure DevOps is not connected. Paste an Azure DevOps personal access token in Settings → Connectors.';
const NO_ORGANIZATION_MSG =
  'Enter your Azure DevOps organization in Settings → Plugins → Azure DevOps. A token for one organization cannot look it up.';

let cachedConfig = { organizations: '' };

async function getAuthHeader() {
  let issued;
  try {
    issued = await hostCall('auth.get_token', { auth_id: 'azure-devops' });
  } catch (err) {
    if (isNotConnectedError(err, NOT_CONNECTED_MSG)) {
      throw new Error(NOT_CONNECTED_MSG);
    }
    throw err instanceof Error ? err : new Error(String(err));
  }
  const token = String(issued?.access_token || '').trim();
  if (!token) {
    throw new Error(NOT_CONNECTED_MSG);
  }
  if (issued.credential === 'oauth') {
    return `Bearer ${token}`;
  }
  const basic = Buffer.from(`:${token}`, 'utf8').toString('base64');
  return `Basic ${basic}`;
}

/** An error for a token Azure DevOps does not take where it was used. */
function refusal(message) {
  return Object.assign(new Error(message), { refused: true });
}

async function adoFetch(url, { method = 'GET', body } = {}) {
  const auth = await getAuthHeader();
  const headers = {
    Authorization: auth,
    Accept: 'application/json',
    'User-Agent': 'Icebow-AzureDevOps-Plugin',
  };
  if (body !== undefined) {
    headers['Content-Type'] = 'application/json';
  }
  const resp = await fetch(url, {
    method,
    headers,
    body: body !== undefined ? JSON.stringify(body) : undefined,
    redirect: 'manual',
    signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS),
  });
  if (resp.status >= 300 && resp.status < 400) {
    resp.body?.cancel().catch(() => {});
    throw refusal(
      `Azure DevOps redirected to sign in (HTTP ${resp.status}). Check your organization name and personal access token in Settings → Connectors.`
    );
  }
  const text = await resp.text();
  if (resp.status === 401 || resp.status === 403) {
    throw refusal(
      `Azure DevOps rejected the token (HTTP ${resp.status}). Check your personal access token scopes in Settings → Connectors.`
    );
  }
  if (!resp.ok) {
    let detail = `Azure DevOps HTTP ${resp.status}`;
    try {
      const parsed = JSON.parse(text);
      if (parsed?.message) detail = parsed.message;
    } catch {}
    throw new Error(detail);
  }
  if (!text.trim()) return null;
  try {
    return JSON.parse(text);
  } catch {
    // A token it does not take can be answered with its sign-in page instead of an error.
    throw refusal('Azure DevOps returned a non-JSON response (check organization name and token).');
  }
}

function splitRepo(repo) {
  const parts = String(repo || '')
    .trim()
    .replace(/^\/+|\/+$/g, '')
    .split('/');
  if (parts.length !== 3 || parts.some((p) => !p)) {
    throw new Error(`Invalid Azure DevOps repository \`${repo}\` (expected org/project/repo).`);
  }
  return parts;
}

function enc(segment) {
  return encodeURIComponent(segment);
}

function stripHeads(refName) {
  const s = String(refName || '');
  return s.startsWith('refs/heads/') ? s.slice('refs/heads/'.length) : s;
}

function parseIsoMs(raw) {
  if (!raw) return 0;
  const ms = Date.parse(raw);
  return Number.isFinite(ms) && ms > 0 ? ms : 0;
}

function normalizeStatus(raw) {
  switch (String(raw || 'active').toLowerCase()) {
    case 'completed':
      return 'merged';
    case 'abandoned':
      return 'closed';
    default:
      return 'open';
  }
}

function mapMergeability(raw) {
  switch (String(raw || '').toLowerCase()) {
    case 'succeeded':
      return 'mergeable';
    case 'conflicts':
    case 'rejectedbypolicy':
    case 'failure':
      return 'conflicting';
    default:
      return 'unknown';
  }
}

function mapReviewDecision(reviewers) {
  const list = Array.isArray(reviewers) ? reviewers : [];
  if (list.some((r) => typeof r?.vote === 'number' && r.vote <= -5)) {
    return 'changes_requested';
  }
  if (list.some((r) => typeof r?.vote === 'number' && r.vote >= 5)) {
    return 'approved';
  }
  return 'none';
}

function mapIdentityName(identity) {
  return String(identity?.displayName || identity?.uniqueName || identity?.id || '').trim();
}

function pullWebUrl(host, org, project, repoName, number) {
  return `https://${host}/${enc(org)}/${enc(project)}/_git/${enc(repoName)}/pullrequest/${number}`;
}

function mapPullSummary(pr, host, org, project, repoName) {
  const number = Number(pr.pullRequestId || 0);
  const fullRepo = `${org}/${project}/${repoName}`;
  return {
    number,
    title: String(pr.title || ''),
    url: pullWebUrl(host, org, project, repoName, number),
    state: normalizeStatus(pr.status),
    repo: fullRepo,
    author: mapIdentityName(pr.createdBy),
    draft: Boolean(pr.isDraft),
    fork: Boolean(pr.forkSource),
    head_branch: stripHeads(pr.sourceRefName),
    base_branch: stripHeads(pr.targetRefName),
    head_sha: String(pr.lastMergeSourceCommit?.commitId || ''),
    mergeable: mapMergeability(pr.mergeStatus),
    review_decision: mapReviewDecision(pr.reviewers),
    checks: 'none',
    comment_count: 0,
    updated_ms: parseIsoMs(pr.closedDate || pr.creationDate),
    labels: Array.isArray(pr.labels)
      ? pr.labels.filter((l) => l?.active !== false && l?.name).map((l) => String(l.name))
      : [],
  };
}

function isNewerStatus(candidate, current) {
  const candMs = parseIsoMs(candidate?.updatedDate || candidate?.creationDate);
  const currMs = parseIsoMs(current?.updatedDate || current?.creationDate);
  if (candMs !== currMs) return candMs > currMs;
  const candId = Number(candidate?.id);
  const currId = Number(current?.id);
  if (Number.isFinite(candId) && Number.isFinite(currId) && candId !== currId) {
    return candId > currId;
  }
  return true;
}

function mapStatuses(statuses) {
  const list = Array.isArray(statuses) ? statuses : [];
  // Keep latest status per genre/name context by timestamp / id.
  const latest = new Map();
  for (const s of list) {
    const genre = s?.context?.genre ? `${s.context.genre}/` : '';
    const name = `${genre}${s?.context?.name || s?.description || 'status'}`;
    const prev = latest.get(name);
    if (!prev || isNewerStatus(s, prev)) {
      latest.set(name, s);
    }
  }
  const out = [];
  for (const [name, s] of latest.entries()) {
    const raw = String(s.state || '').toLowerCase();
    let status = 'in_progress';
    let conclusion = '';
    if (raw === 'succeeded') {
      status = 'completed';
      conclusion = 'success';
    } else if (raw === 'failed' || raw === 'error') {
      status = 'completed';
      conclusion = 'failure';
    } else if (raw === 'notapplicable') {
      status = 'completed';
      conclusion = 'skipped';
    }
    out.push({
      name,
      status,
      conclusion,
      url: String(s.targetUrl || ''),
      required: false,
      awaiting_approval: false,
    });
  }
  return out;
}

function isResolvedThreadStatus(status) {
  const s = String(status || '').toLowerCase();
  return s === 'fixed' || s === 'closed' || s === 'wontfix' || s === 'bydesign' || status === 2 || status === 3 || status === 4 || status === 5;
}

function isSystemComment(comment) {
  const t = comment?.commentType;
  return t === 'system' || t === 2 || comment?.isDeleted === true;
}

async function fetchViewer(org) {
  try {
    const data = await adoFetch(`${API_ORIGIN}/${enc(org)}/_apis/connectionData?api-version=7.1-preview.1`);
    const u = data?.authenticatedUser;
    return {
      id: String(u?.id || ''),
      name: String(u?.providerDisplayName || u?.customDisplayName || u?.properties?.Account?.$value || '').trim(),
    };
  } catch {
    return { id: '', name: '' };
  }
}

async function discoverOrganizations() {
  const configured = String(cachedConfig.organizations || '')
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  if (configured.length > 0) {
    return configured;
  }
  try {
    const profile = await adoFetch(`${VSSPS_ORIGIN}/_apis/profile/profiles/me?api-version=${API_VERSION}`);
    const memberId = profile?.id;
    if (!memberId) return [];
    const accounts = await adoFetch(
      `${VSSPS_ORIGIN}/_apis/accounts?memberId=${enc(memberId)}&api-version=${API_VERSION}`
    );
    return (accounts?.value || []).map((a) => String(a?.accountName || '').trim()).filter(Boolean);
  } catch (err) {
    throw err?.refused ? new Error(NO_ORGANIZATION_MSG) : err;
  }
}

async function listRepos(host, params) {
  const query = String(params?.query || '').trim().toLowerCase();
  const limit = Math.max(1, Math.min(Number(params?.limit || 100), 200));
  const orgs = await discoverOrganizations();
  const out = [];
  for (const org of orgs) {
    const resp = await adoFetch(`${API_ORIGIN}/${enc(org)}/_apis/git/repositories?api-version=${API_VERSION}`);
    for (const r of resp?.value || []) {
      if (r?.isDisabled) continue;
      const project = String(r?.project?.name || '').trim();
      const repoName = String(r?.name || '').trim();
      if (!project || !repoName) continue;
      const fullName = `${org}/${project}/${repoName}`;
      if (query && !fullName.toLowerCase().includes(query)) continue;
      out.push({
        full_name: fullName,
        description: String(r?.project?.description || ''),
        private: String(r?.project?.visibility || 'private').toLowerCase() !== 'public',
        archived: false,
        default_branch: stripHeads(r?.defaultBranch),
        html_url: `https://${host}/${enc(org)}/${enc(project)}/_git/${enc(repoName)}`,
        updated_ms: parseIsoMs(r?.project?.lastUpdateTime),
      });
    }
  }
  out.sort((a, b) => b.updated_ms - a.updated_ms || a.full_name.localeCompare(b.full_name));
  return { repos: out.slice(0, limit) };
}

async function listPulls(host, repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const state = String(params?.state || 'open').toLowerCase();
  const status =
    state === 'all' ? 'all' : state === 'merged' ? 'completed' : state === 'closed' ? 'abandoned' : 'active';
  const limit = Math.max(1, Math.min(Number(params?.limit || 30), 100));
  const query = String(params?.query || '').trim().toLowerCase();
  const branch = String(params?.branch || '').trim();

  const baseParams = {
    'searchCriteria.status': status,
  };
  if (branch) {
    baseParams['searchCriteria.sourceRefName'] = branch.startsWith('refs/heads/') ? branch : `refs/heads/${branch}`;
  }
  const mine = params?.author === '@me';
  if (mine) {
    const { id } = await fetchViewer(org);
    if (!id) throw new Error('Could not tell who is signed in to Azure DevOps.');
    baseParams['searchCriteria.creatorId'] = id;
  }

  const endpoint = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests`;
  if (!query) {
    const qs = new URLSearchParams({ ...baseParams, '$top': String(limit), 'api-version': API_VERSION });
    const resp = await adoFetch(`${endpoint}?${qs}`);
    const pulls = (resp?.value || []).map((pr) => mapPullSummary(pr, host, org, project, repoName));
    return { pulls: pulls.slice(0, limit), author: mine ? params.author : undefined };
  }

  const pageSize = 100;
  const matched = [];
  for (let page = 0; page < MAX_PR_PAGES && matched.length < limit; page += 1) {
    const qs = new URLSearchParams({ ...baseParams, '$top': String(pageSize) });
    if (page > 0) qs.set('$skip', String(page * pageSize));
    qs.set('api-version', API_VERSION);
    const resp = await adoFetch(`${endpoint}?${qs}`);
    const rawPage = Array.isArray(resp?.value) ? resp.value : [];
    for (const pr of rawPage) {
      const mapped = mapPullSummary(pr, host, org, project, repoName);
      if (mapped.title.toLowerCase().includes(query)) {
        matched.push(mapped);
        if (matched.length >= limit) break;
      }
    }
    if (rawPage.length < pageSize) break;
  }
  return { pulls: matched.slice(0, limit), author: mine ? params.author : undefined };
}

async function fetchBranchTip(org, project, repoName, branch) {
  if (!branch) return null;
  try {
    const filter = `heads/${branch}`;
    const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/refs?filter=${enc(filter)}&api-version=${API_VERSION}`;
    const resp = await adoFetch(url);
    const exact = (resp?.value || []).find((r) => r?.name === `refs/heads/${branch}`);
    if (!exact) {
      return { exists: false };
    }
    return {
      exists: true,
      sha: String(exact.objectId || ''),
      protected: Boolean(exact.isLocked),
    };
  } catch {
    return null;
  }
}

async function getPull(host, repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const number = Number(params?.number || 0);
  if (!Number.isInteger(number) || number <= 0) {
    throw new Error('`pulls.get` requires a positive pull request number.');
  }
  const base = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests/${number}`;
  const pr = await adoFetch(`${base}?api-version=${API_VERSION}`);
  const [statusesResp, threadsResp, viewer] = await Promise.all([
    adoFetch(`${base}/statuses?api-version=${API_VERSION}`).catch(() => ({ value: [] })),
    adoFetch(`${base}/threads?api-version=${API_VERSION}`).catch(() => ({ value: [] })),
    fetchViewer(org),
  ]);

  const summary = mapPullSummary(pr, host, org, project, repoName);
  const checks = mapStatuses(statusesResp?.value);

  // Known org participants on this PR (viewer, creator, reviewers) are trusted for PR Watch wakes.
  const trustedIds = new Set();
  if (viewer.id) trustedIds.add(viewer.id.toLowerCase());
  if (pr?.createdBy?.id) trustedIds.add(String(pr.createdBy.id).toLowerCase());
  for (const rev of pr?.reviewers || []) {
    if (rev?.id) trustedIds.add(String(rev.id).toLowerCase());
  }

  const threads = [];
  const comments = [];
  for (const t of threadsResp?.value || []) {
    if (t?.isDeleted) continue;
    const rawComments = (t?.comments || []).filter((c) => !isSystemComment(c) && String(c?.content || '').trim());
    if (rawComments.length === 0) continue;
    const mapped = rawComments.map((c) => {
      const authorId = String(c?.author?.id || '').toLowerCase();
      return {
        id: `${t.id}-${c.id}`,
        author: mapIdentityName(c.author),
        body: String(c.content || ''),
        updated_ms: parseIsoMs(c.lastUpdatedDate || c.publishedDate),
        trusted: Boolean(authorId && trustedIds.has(authorId)),
      };
    });
    const filePath = String(t?.threadContext?.filePath || '').replace(/^\/+/, '');
    if (filePath) {
      const first = mapped[0];
      const last = mapped[mapped.length - 1];
      const line =
        Number(t?.threadContext?.rightFileStart?.line || t?.threadContext?.leftFileStart?.line || 0) || null;
      threads.push({
        id: String(t.id),
        path: filePath,
        line,
        author: last.author || first.author,
        body: last.body,
        resolved: isResolvedThreadStatus(t.status),
        updated_ms: last.updated_ms,
        trusted: last.trusted,
        comments: mapped,
      });
    } else {
      for (const entry of mapped) {
        comments.push(entry);
      }
    }
  }
  summary.comment_count = comments.length + threads.filter((t) => !t.resolved).length;

  let branchTip = null;
  if (summary.state === 'merged' && !summary.fork && summary.head_branch) {
    branchTip = await fetchBranchTip(org, project, repoName, summary.head_branch);
  }

  return {
    summary,
    body: String(pr.description || ''),
    checks,
    threads,
    comments,
    viewer: viewer.name,
    base_sha: String(pr.lastMergeTargetCommit?.commitId || ''),
    created_ms: parseIsoMs(pr.creationDate) || null,
    branch_tip: branchTip,
    allowed_merge_methods: ['squash', 'merge', 'rebase'],
  };
}

async function diffPull(repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const number = Number(params?.number || 0);
  const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests/${number}?api-version=${API_VERSION}`;
  const pr = await adoFetch(url);
  const base = String(pr?.lastMergeTargetCommit?.commitId || '').trim();
  const head = String(pr?.lastMergeSourceCommit?.commitId || '').trim();
  if (!base || !head) {
    throw new Error(`Azure DevOps did not report base and head commits for PR #${number}.`);
  }
  // Azure DevOps does not offer a unified diff REST endpoint; icebowd diffs base..head via git.
  return { base, head };
}

async function mergePull(repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const number = Number(params?.number || 0);
  const expectedHead = String(params?.expected_head_sha || '').trim();
  const mergeStrategy =
    params?.method === 'merge' ? 'noFastForward' : params?.method === 'rebase' ? 'rebase' : 'squash';
  const title = mergeStrategy === 'rebase' ? '' : String(params?.title || '').trim();
  const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests/${number}?api-version=${API_VERSION}`;
  const updated = await adoFetch(url, {
    method: 'PATCH',
    body: {
      status: 'completed',
      lastMergeSourceCommit: { commitId: expectedHead },
      completionOptions: title ? { mergeStrategy, mergeCommitMessage: title } : { mergeStrategy },
    },
  });
  return { head_sha: String(updated?.lastMergeSourceCommit?.commitId || expectedHead) };
}

async function postPullComment(org, project, repoName, number, body) {
  const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests/${number}/threads?api-version=${API_VERSION}`;
  await adoFetch(url, {
    method: 'POST',
    body: {
      comments: [{ parentCommentId: 0, content: body, commentType: 1 }],
      status: 1,
    },
  });
}

async function reviewPull(repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const number = Number(params?.number || 0);
  const verdict = String(params?.verdict || 'comment').toLowerCase();
  const body = String(params?.body || '').trim();

  if (verdict === 'approve' || verdict === 'request_changes') {
    const viewer = await fetchViewer(org);
    if (!viewer.id) {
      throw new Error('Could not identify your Azure DevOps user ID to submit a review vote.');
    }
    const vote = verdict === 'approve' ? 10 : -5;
    const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/pullrequests/${number}/reviewers/${enc(viewer.id)}?api-version=${API_VERSION}`;
    await adoFetch(url, { method: 'PUT', body: { id: viewer.id, vote } });
  }
  if (body) {
    await postPullComment(org, project, repoName, number, body);
  }
  return {};
}

async function postComment(repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const kind = String(params?.kind || 'pull_request');
  if (kind === 'issue') {
    throw new Error('Commenting on work items is not supported via the pull request comments API.');
  }
  const number = Number(params?.number || 0);
  const body = String(params?.body || '').trim();
  await postPullComment(org, project, repoName, number, body);
  return {};
}

async function deleteBranch(repo, params) {
  const [org, project, repoName] = splitRepo(repo);
  const branch = stripHeads(params?.branch);
  if (!branch) throw new Error('`branches.delete` requires a branch name.');
  const tip = await fetchBranchTip(org, project, repoName, branch);
  if (!tip || !tip.exists || !tip.sha) {
    return {};
  }
  const url = `${API_ORIGIN}/${enc(org)}/${enc(project)}/_apis/git/repositories/${enc(repoName)}/refs?api-version=${API_VERSION}`;
  const resp = await adoFetch(url, {
    method: 'POST',
    body: [
      {
        name: `refs/heads/${branch}`,
        oldObjectId: tip.sha,
        newObjectId: '0000000000000000000000000000000000000000',
      },
    ],
  });
  const outcome = Array.isArray(resp?.value) ? resp.value[0] : null;
  if (!outcome || outcome.success !== true) {
    const detail = String(outcome?.customMessage || outcome?.updateStatus || 'ref update rejected').trim();
    throw new Error(`Azure DevOps refused to delete branch \`${branch}\`: ${detail}`);
  }
  return {};
}

async function handleForge(req) {
  const { op, host, repo, params } = req || {};
  switch (op) {
    case 'repos.list':
      return listRepos(host || 'dev.azure.com', params);
    case 'pulls.list':
      return listPulls(host || 'dev.azure.com', repo, params);
    case 'pulls.get':
      return getPull(host || 'dev.azure.com', repo, params);
    case 'pulls.diff':
      return diffPull(repo, params);
    case 'pulls.merge':
      return mergePull(repo, params);
    case 'pulls.review':
      return reviewPull(repo, params);
    case 'comments.post':
      return postComment(repo, params);
    case 'branches.delete':
      return deleteBranch(repo, params);
    case 'issues.list':
    case 'issues.get':
      return { unsupported: true };
    default:
      throw new Error(`Unsupported Azure DevOps forge op: ${op}`);
  }
}

function takeConfig({ config }) {
  cachedConfig = { ...cachedConfig, ...config };
}

serve({ initialize: takeConfig, config_changed: takeConfig, forge: handleForge }, { strict: true });
